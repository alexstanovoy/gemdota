//! One binding for the stock HUD. Data comes from the displayed cut.
//! The latest observation participates in command admission only.
mod aghs;
mod bar;
pub(crate) mod controls;
mod feed;
mod forms;
mod hero_demo;
mod item_face;
mod items;
pub(crate) mod minimap;
mod neutrals;
mod shop;
mod spell_card;
mod squad;
mod tooltip;
mod upgrade_choice;
mod worth;
use crate::api::{
    AbilityKeybind, Action, CastSlot, Control, Duration, Input, Instant, LobbyView, MatchSnapshot,
    Outcome, PauseRight, Perspective, Phase, Presented, Speed, TalentPick, Tick, TickRate,
    WorldFrame,
};
use crate::input::{Binding, item_at};
use alloc::{collections::BTreeMap, format, string::String, sync::Arc, vec::Vec};
pub use bar::{placeholder, told_by_badge};
use dotaoss_core::{AlternateAction, rules::TALENT_LEVELS};
use dotaoss_proto::{
    AbilityId, AbilitySlot, Audience, Body, DamageKind, EffectView, EntityId, Fixed, Heard, HeroId,
    Inflictor, ItemId, ItemSlot, ItemView, MapRuleSource, PlayerView, SlotId, Speaker, TalentSlot,
    Target, Team, UnitView, Vec2,
};
use gemdota_assets::{CursorKind, HeroScriptMeta};
use gemdota_ui::{
    ActionId, Error, Image, LayoutUnit, LocKey, PanelId, PlayerText, Pointer, PointerEvent, Ratio,
    Ui, UiText, UiTime, Viewport, Work, hud,
};
pub use hero_demo::{DemoContext, DemoHostCommand, HeroDemoArt, ResolvedDemoEvent};
use item_face::ItemArt;
pub use item_face::ItemFaces;
pub use minimap::{HeroMark, HeroMarks, MinimapIcons};
pub use shop::{Gift, Purchase, PurchaseAvailability, Quote, QuoteParts};
#[cfg(any(test, feature = "snapshot"))]
pub use tooltip::{
    EffectAuditEntry, TooltipAuditEntry, all_effect_audit_entries, all_tooltip_audit_entries,
};
pub use tooltip::{
    HeroBonusContext, ability_specials_from_core, hero_ability_tooltip, item_specials_from_core,
    talent_specials_from_core, upgrade_specials_from_core,
};

// Ability buttons use 0..N, topbar focus portraits use TOP_FOCUS_BASE + slot,
// shop products use 1<<16 + item, shop UI controls use 1<<17 + idx,
// talent controls use TALENT_BASE + idx, and native controls use u32::MAX - idx.
const TOP_FOCUS_BASE: u32 = 1 << 15;
/// The level that opens the highest talents.
const TRUNK_TOP_LEVEL: u8 = TALENT_LEVELS[TALENT_LEVELS.len() - 1];
/// The names that the key table has for what the open tree learns.
const TALENT_PICK_ACTIONS: [&str; 3] = [
    "TalentUpgradeStatLeft",
    "TalentUpgradeStatRight",
    "TalentUpgradeAttribute",
];
const TALENT_TOGGLE_KEY: u32 = (1 << 18) + 1;
const TALENT_ATTR_KEY: u32 = (1 << 18) + 2;
const TALENT_SLOT_BASE: u32 = (1 << 18) + 16;
const LEARN_ABILITY_BASE: u32 = (1 << 18) + 64;
const USE_ITEM_BASE: u32 = (1 << 18) + 128;
const TRANSPORT_PLAY_PAUSE_KEY: u32 = (1 << 19) + 1;
const TRANSPORT_SKIP_BACK_60_KEY: u32 = (1 << 19) + 2;
const TRANSPORT_SKIP_BACK_10_KEY: u32 = (1 << 19) + 3;
const TRANSPORT_SKIP_FWD_10_KEY: u32 = (1 << 19) + 4;
const TRANSPORT_SKIP_FWD_60_KEY: u32 = (1 << 19) + 5;
const TRANSPORT_SCRUBBER_KEY: u32 = (1 << 19) + 6;
const TRANSPORT_PERSP_RADIANT_KEY: u32 = (1 << 19) + 7;
const TRANSPORT_PERSP_DIRE_KEY: u32 = (1 << 19) + 8;
const TRANSPORT_PERSP_SPEC_KEY: u32 = (1 << 19) + 9;
const TRANSPORT_COLLAPSE_KEY: u32 = (1 << 19) + 10;
const TRANSPORT_SPEED_LESS_KEY: u32 = (1 << 19) + 11;
const TRANSPORT_SPEED_MORE_KEY: u32 = (1 << 19) + 12;
const TRANSPORT_SPEED_BASE: u32 = (1 << 19) + 16;
const MENU_DASHBOARD_KEY: u32 = (1 << 20) + 1;
const MENU_SETTINGS_KEY: u32 = (1 << 20) + 2;
const MENU_SCOREBOARD_KEY: u32 = (1 << 20) + 3;
const CHAT_EXPIRE_NANOS: u64 = 10_000_000_000;
const PING_DURATION_NANOS: u64 = 2_500_000_000;
const MAX_MINIMAP_PINGS: usize = 8;

/// Resolved stock map-rule & innate fallback buff icons from `pak01_dir.vpk`.
#[derive(Clone, Debug, Default)]
pub struct BuffIcons {
    pub fountain: Option<Image>,
    pub tower_guard: Option<Image>,
    pub backdoor: Option<Image>,
    pub fortified: Option<Image>,
    pub outpost: Option<Image>,
    pub innate: Option<Image>,
}

#[derive(Clone, Copy, Default)]
struct TransportState {
    collapsed: bool,
    scrubbing: bool,
    paused: bool,
    speed_quarters: u8,
    tick: u32,
    range: Option<(u32, u32)>,
    rate_hz: u16,
    revision: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TimedPing {
    at: Instant,
    world: Vec2,
    color: [u8; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DisplayedHud {
    pub stamp: Presented,
    pub command_seat: Option<SlotId>,
}

/// Whose talent tree the interface shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TalentsOf {
    hero: HeroId,
    /// Whose hero it is. Nothing tells what a hero without a player has learned.
    seat: Option<SlotId>,
}

impl TalentsOf {
    /// The tree of `unit`, which is of `owner`, or that of `owner` alone while its hero is dead.
    fn shown(
        frame: &WorldFrame<'_>,
        unit: Option<&UnitView>,
        owner: Option<&PlayerView>,
    ) -> Option<Self> {
        let of_player = |player: &PlayerView| Self {
            hero: player.hero,
            seat: Some(player.slot),
        };
        let Some(unit) = unit else {
            return owner.map(of_player);
        };
        let hero = unit.hero?;
        let player = frame.seat_of(unit);
        // An illusion has what its hero has learned.
        let player = player.or(owner.filter(|owner| owner.hero == hero));
        Some(player.map_or(Self { hero, seat: None }, of_player))
    }
}

pub enum HudPress {
    Scan(Presented, dotaoss_proto::SlotId),
    Ability(AbilityPress),
    Command(Input),
    Commands(Vec<Input>),
    FocusWorld(Vec2),
    MinimapPing(Vec2),
    /// The portrait of the selected unit is held, or was let go.
    Portrait {
        held: bool,
    },
    /// An item was let go over the world.
    PutItem {
        holder: EntityId,
        slot: ItemSlot,
    },
    /// The menu was asked for, while the match goes on.
    LeaveMatch,
    /// The match is over for this player.
    Disconnect,
    OpenSettings,
    ToggleScoreboard,
    HudStateChanged,
}

/// The button of an ability or of an item was pressed.
pub struct AbilityPress {
    pub(crate) stamp: Presented,
    pub(crate) binding: Binding,
}

impl AbilityPress {
    pub fn cast(self, target: Target) -> Input {
        Input::Play(self.stamp, self.binding.slot.cast(target))
    }
}

/// What an ability or an item lacks to be used: time, mana or both.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unready {
    cooldown_micros: Option<u32>,
    lacks_mana: bool,
}

impl Unready {
    /// What `slot` of a unit lacks, whose player has this seat.
    pub fn of(actor: &UnitView, seat: SlotId, slot: CastSlot, rate: TickRate) -> Option<Self> {
        let (left, cost) = match slot {
            CastSlot::Ability(slot) => {
                let ability = actor.abilities.get(usize::from(slot.index()))?;
                (ability.cooldown_left(), ability.mana_cost())
            }
            CastSlot::Item(slot) => {
                let item = item_at(actor, seat, slot)?;
                (item.cooldown_left(), Some(item.mana_cost()))
            }
        };
        let cooldown_micros = micros(left.count(), rate).ok().filter(|&left| left > 0);
        let lacks_mana = cost.is_some_and(|cost| cost > actor.mana);
        (cooldown_micros.is_some() || lacks_mana).then_some(Self {
            cooldown_micros,
            lacks_mana,
        })
    }
}

struct Button {
    panel: PanelId,
    binding: Option<Binding>,
    revision: u64,
}

impl Button {
    fn new(panel: PanelId) -> Self {
        Self {
            panel,
            binding: None,
            revision: 0,
        }
    }

    /// Cast `binding` from now on. A press that began on another one is void.
    fn bind(&mut self, binding: Option<Binding>, changed_feed: bool) -> Result<(), Error> {
        if changed_feed || self.binding != binding {
            self.revision = self
                .revision
                .checked_add(1)
                .ok_or(Error::Limit("ability binding revision"))?;
            self.binding = binding;
        }
        Ok(())
    }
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
                deed: None,
            }),
            _ => None,
        };
        Ok(Self { at, heard, message })
    }

    pub fn message(&self) -> Option<&hud::Message> {
        self.message.as_ref()
    }
}

pub struct MatchHud {
    controls: controls::Controls,
    shop: shop::Shop,
    messages: Vec<hud::Message>,
    kills: Vec<hud::Kill>,
    news: Vec<hud::News>,
    hud: hud::Hud,
    buttons: Vec<Button>,
    ability_hosts: Vec<PanelId>,
    ability_buttons: Vec<PanelId>,
    item_hosts: Vec<PanelId>,
    item_buttons: Vec<PanelId>,
    item_slots: Vec<Button>,
    abilities: Vec<hud::AbilitySlot>,
    buffs: Vec<hud::BuffSlot>,
    shown: Option<DisplayedHud>,
    top_slots: [Option<SlotId>; 10],
    top_revision: u64,
    talent_open: bool,
    /// Whose tree was shown last. The open tree closes once the interface tells of another.
    talents_of: Option<TalentsOf>,
    /// Whether the player learns talents for them.
    can_learn_talents: bool,
    talent_revision: u64,
    /// What each key of the open tree learns, by the number of its [`TalentPick`].
    talent_picks: [Option<Action>; 3],
    /// Whether the open tree had something to learn.
    talent_offers: bool,
    /// The actor and cast slot currently awaiting a target from the input router.
    pending_slot: Option<(Option<EntityId>, CastSlot)>,
    colorblind: bool,
    upgrade_choice: upgrade_choice::UpgradeChoice,
    spell_card: spell_card::SpellCard,
    chat_active: bool,
    chat_channel: hud::Channel,
    chat_draft: String,
    scores: Option<hud::Scoreboard>,
    hero_names: BTreeMap<u16, LocKey>,
    hero_portraits: BTreeMap<HeroId, Image>,
    hud_portraits: BTreeMap<HeroId, Image>,
    minimap_icons: BTreeMap<HeroId, Image>,
    minimap_marks: MinimapIcons,
    hero_marks: HeroMarks,
    rune_memory: minimap::RuneMemory,
    stat_parts: StatPartsFn,
    ability_icons: BTreeMap<AbilityId, Image>,
    item_icons: BTreeMap<ItemId, Image>,
    item_faces: ItemFaces,
    buff_icons: BuffIcons,
    placeholder_icons: BTreeMap<&'static str, Image>,
    scripts: BTreeMap<HeroId, HeroScriptMeta>,
    minimap: Option<Image>,
    map_bounds: Option<[i32; 4]>,
    minimap_frustum: Option<[[Ratio; 2]; 4]>,
    minimap_fog: Option<Arc<hud::MinimapFog>>,
    pings: Vec<TimedPing>,
    transport: TransportState,
    hero_demo: hero_demo::HeroDemoState,
    minimap_dragging: bool,
    portrait_held: bool,
    items: items::ItemHands,
    keys: Option<crate::keys::Keys>,
    hotkeys_dirty: bool,
    last_hotkey_commandable: Option<bool>,
    alt_held: bool,
    lifetime_effects: Vec<dotaoss_proto::EffectId>,
    squad: squad::SquadPanels,
    learn_held: bool,
    flipped: bool,
    minimap_is_large: bool,
    minimap_is_bare: bool,
    /// How long a press on the minimap does nothing after the pointer came to it, and when it did.
    minimap_deaf_for: Duration,
    minimap_entered: Option<Instant>,
    notice: Option<hud::Notice>,
    unready: Option<hud::Unready>,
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
            .map(Button::new)
            .collect::<Vec<_>>();
        let item_slots = item_buttons.iter().copied().map(Button::new).collect();
        let hero_demo = hero_demo::HeroDemoState::new(hud.hero_demo_controls());
        Self {
            controls: Default::default(),
            shop: Default::default(),
            messages: Vec::with_capacity(hud.chat_capacity()),
            kills: Vec::new(),
            news: Vec::new(),
            hud,
            abilities: Vec::with_capacity(buttons.len()),
            buffs: Vec::new(),
            buttons,
            ability_hosts,
            ability_buttons,
            item_hosts,
            item_buttons,
            item_slots,
            shown: None,
            top_slots: [None; 10],
            top_revision: 0,
            talent_open: false,
            talents_of: None,
            can_learn_talents: false,
            talent_revision: 1,
            pending_slot: None,
            colorblind: false,
            talent_picks: [None; 3],
            talent_offers: false,
            upgrade_choice: Default::default(),
            spell_card: Default::default(),
            chat_active: false,
            chat_channel: hud::Channel::Allies,
            chat_draft: String::new(),
            scores: None,
            hero_names: BTreeMap::new(),
            hero_portraits: BTreeMap::new(),
            hud_portraits: BTreeMap::new(),
            minimap_icons: BTreeMap::new(),
            minimap_marks: MinimapIcons::default(),
            hero_marks: HeroMarks::default(),
            rune_memory: minimap::RuneMemory::default(),
            stat_parts: whole,
            ability_icons: BTreeMap::new(),
            item_icons: BTreeMap::new(),
            item_faces: ItemFaces::new(),
            buff_icons: BuffIcons::default(),
            placeholder_icons: BTreeMap::new(),
            scripts: BTreeMap::new(),
            minimap: None,
            map_bounds: None,
            minimap_frustum: None,
            minimap_fog: None,
            pings: Vec::new(),
            transport: TransportState {
                revision: 1,
                speed_quarters: Speed::Normal.quarters(),
                ..TransportState::default()
            },
            hero_demo,
            minimap_dragging: false,
            portrait_held: false,
            items: items::ItemHands::default(),
            keys: None,
            hotkeys_dirty: true,
            last_hotkey_commandable: None,
            alt_held: false,
            lifetime_effects: parse_lifetime_effects(),
            squad: squad::SquadPanels::default(),
            learn_held: false,
            flipped: false,
            minimap_is_large: false,
            minimap_is_bare: false,
            minimap_deaf_for: Duration::from_nanos(0),
            minimap_entered: None,
            notice: None,
            unready: None,
        }
    }

    /// Tell the player why something is turned down, by the stock name of the line.
    pub fn notify(&mut self, at: Instant, line: &str) -> Result<(), Error> {
        let text = self.hud.ui.token(line)?;
        self.notice = Some(hud::Notice {
            at: ui_time(at),
            text,
        });
        Ok(())
    }

    /// Tell at the cursor, a pixel of the screen, what was asked for and is not ready.
    pub fn tell_unready(&mut self, at: Instant, cursor: [u32; 2], unready: Unready) {
        let [x, y] = cursor.map(|along| i32::try_from(along).unwrap_or(i32::MAX));
        self.unready = Some(hud::Unready {
            at: ui_time(at),
            cursor: self.hud.ui.viewport().point(x, y),
            cooldown_micros: unready.cooldown_micros,
            lacks_mana: unready.lacks_mana,
        });
    }

    pub fn set_ctrl_held(&mut self, held: bool) {
        self.squad.ctrl_held = held;
    }

    /// The units that the strip shows, each with its panel.
    pub fn units_in_strip(&self) -> impl Iterator<Item = (PanelId, EntityId)> {
        let shown = self.squad.on_page().enumerate();
        shown.filter_map(|(at, unit)| Some((self.hud.strip_cell(at)?, unit)))
    }

    #[must_use]
    pub fn is_alt_held(&self) -> bool {
        self.alt_held
    }

    pub fn set_alt_held(&mut self, held: bool) {
        self.alt_held = held;
    }

    /// Ctrl turns the keys of abilities and of the talent tree into keys that learn. Only then the
    /// game tells the key of what is still to be learned.
    pub fn set_learn_held(&mut self, held: bool) {
        self.learn_held = held;
    }

    /// True while the user is actively dragging a HUD control (minimap, timeline scrubber,
    /// scrollbar, or pressed HUD control), during which camera edge-pan must stay suppressed.
    #[must_use]
    pub fn is_dragging_control(&self) -> bool {
        self.transport.scrubbing
            || self.minimap_dragging
            || self.portrait_held
            || self.items.is_carrying()
            || self.hud.ui.captured().is_some()
    }

    pub(crate) fn is_carrying_item(&self) -> bool {
        self.items.is_carrying()
    }

    /// Synchronize active key bindings so `<DOTAHotkey>` HUD panels reflect live bindings.
    pub fn set_keys(&mut self, keys: &crate::keys::Keys) {
        if self.keys.as_ref() != Some(keys) {
            self.keys = Some(keys.clone());
            self.hotkeys_dirty = true;
        }
    }

    #[must_use]
    pub fn hud(&self) -> &hud::Hud {
        &self.hud
    }

    #[must_use]
    pub fn transport_visible(&self) -> bool {
        self.hud.transport_visible()
    }

    pub fn set_transport_collapsed(&mut self, collapsed: bool) {
        self.transport.collapsed = collapsed;
    }

    #[must_use]
    pub fn transport_collapsed(&self) -> bool {
        self.transport.collapsed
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

    /// Whether what is told apart by colour alone has the colours for those who do not see all of them.
    pub fn set_colorblind(&mut self, colorblind: bool) {
        self.colorblind = colorblind;
    }

    /// The icons of items that change with what is done with them.
    pub fn set_item_faces(&mut self, faces: ItemFaces) {
        self.item_faces = faces;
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

    /// Update only the map-specific minimap texture and bounds in place without remounting
    /// the Panorama HUD tree when switching maps (`Demo` <-> `Practice`).
    pub fn set_minimap(&mut self, minimap: Option<Image>, map_bounds: Option<[i32; 4]>) {
        self.minimap = minimap;
        self.map_bounds = map_bounds;
    }

    /// Supply the rule that tells what a unit is worth by itself from what is added to it.
    pub fn set_stat_parts(&mut self, parts: StatPartsFn) {
        self.stat_parts = parts;
    }

    /// Say what stands for heroes on the minimap.
    pub fn set_hero_marks(&mut self, marks: HeroMarks) {
        self.hero_marks = marks;
    }

    /// Supply the icons of the minimap's sheet and the scripts of units.
    pub fn set_minimap_marks(&mut self, marks: MinimapIcons) {
        self.minimap_marks = marks;
    }

    /// Supply stock map-rule buff spellicons and innate fallback icon.
    pub fn set_buff_icons(&mut self, icons: BuffIcons) {
        self.buff_icons = icons;
    }

    /// Supply what the scripts of the heroes say beside the rules.
    pub fn set_hero_scripts(&mut self, scripts: &[HeroScriptMeta]) {
        let scripts = scripts.iter().filter_map(|script| {
            let hero = dotaoss_core::hero_by_key(&script.key)?;
            Some((hero, script.clone()))
        });
        self.scripts = scripts.collect();
    }

    /// Supply the icons of the abilities that stand in empty slots, by their keys.
    pub fn set_placeholder_icons(&mut self, icons: BTreeMap<&'static str, Image>) {
        self.placeholder_icons = icons;
    }

    /// Supply the 4 ground-plane camera frustum corners projected into normalized `[0..1, 0..1]`
    /// minimap space for the current frame.
    pub fn set_minimap_frustum(&mut self, frustum: Option<[[Ratio; 2]; 4]>) {
        self.minimap_frustum = frustum;
    }

    /// Supply the fog of the world as the minimap shows it, or nothing where all is seen.
    pub fn set_minimap_fog(&mut self, fog: Option<Arc<hud::MinimapFog>>) {
        self.minimap_fog = fog;
    }

    /// Forget what was seen of a match, before another one is shown.
    pub fn forget_match(&mut self) {
        self.show_scores(false);
        self.minimap_frustum = None;
        self.minimap_fog = None;
        self.rune_memory = minimap::RuneMemory::default();
        self.close_chat();
        self.close_shop();
        self.shop.clear_pending_sound();
        self.set_talents_open(false);
        self.pings.clear();
        self.notice = None;
        self.items = items::ItemHands::default();
        self.minimap_dragging = false;
        self.portrait_held = false;
        self.pending_slot = None;
    }

    pub fn set_pending_slot(&mut self, slot: Option<(Option<EntityId>, CastSlot)>) {
        self.pending_slot = slot;
    }

    /// Add a timed ping on the minimap at `world` stamped with `at`.
    pub fn add_minimap_ping(&mut self, at: Instant, world: Vec2, color: [u8; 4]) {
        if self.pings.len() >= MAX_MINIMAP_PINGS {
            self.pings.remove(0);
        }
        self.pings.push(TimedPing { at, world, color });
    }

    /// Toggle the interactive Talent Tree drawer (`StatBranchDrawer`). What is shown may have none.
    pub fn set_talents_open(&mut self, open: bool) {
        let has_tree = self.shown.is_none() || self.talents_of.is_some();
        self.talent_open = open && has_tree;
    }

    #[must_use]
    pub fn talents_open(&self) -> bool {
        self.talent_open
    }

    /// Whether the open tree has its keys to itself. Whoever watches learns nothing with them, nor
    /// does a player for an enemy, and they do what they do without it.
    #[must_use]
    pub fn takes_talent_keys(&self) -> bool {
        self.talent_open && self.can_learn_talents
    }

    /// What a key of the open tree orders: the lowest talent of its side that there is to learn.
    pub fn learn_talent_input(&self, pick: TalentPick) -> Option<Input> {
        let shown = self.shown.filter(|shown| shown.command_seat.is_some())?;
        let action = self.talent_picks[pick as usize]?;
        Some(Input::Play(shown.stamp, action))
    }

    /// Open interactive chat input for a seated player (`Team` or `All`).
    pub fn open_chat(&mut self, audience: Audience) {
        self.chat_active = true;
        self.chat_channel = match audience {
            Audience::All => hud::Channel::All,
            Audience::Team => hud::Channel::Allies,
            Audience::Spectators => hud::Channel::Spectator,
        };
        self.chat_draft.clear();
    }

    pub fn close_chat(&mut self) {
        self.chat_active = false;
        self.chat_draft.clear();
    }

    #[must_use]
    pub fn chat_active(&self) -> bool {
        self.chat_active
    }

    pub fn chat_push_char(&mut self, ch: char) {
        let limit = self.hud.chat_max_chars();
        if self.chat_active && self.chat_draft.chars().count() < limit {
            self.chat_draft.push(ch);
        }
    }

    pub fn chat_backspace(&mut self) {
        if self.chat_active {
            self.chat_draft.pop();
        }
    }

    /// Close chat and return an `Input::Chat` if a non-empty draft was typed.
    pub fn submit_chat(&mut self) -> Option<Input> {
        if !self.chat_active {
            return None;
        }
        self.chat_active = false;
        let text = core::mem::take(&mut self.chat_draft);
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return None;
        }
        let audience = match self.chat_channel {
            hud::Channel::All => Audience::All,
            hud::Channel::Allies => Audience::Team,
            hud::Channel::Spectator => Audience::Spectators,
        };
        Some(Input::Chat {
            audience,
            text: String::from(trimmed),
        })
    }

    /// Convert a normalized minimap UV `[0..1, 0..1]` into world coordinates via cooked `MapFrame`.
    #[must_use]
    pub fn minimap_uv_to_world(&self, uv: [Ratio; 2]) -> Option<Vec2> {
        let [min_x, min_y, span_x, span_y] = self.map_bounds?;
        if span_x <= 0 || span_y <= 0 {
            return None;
        }
        let wx = min_x + ((i64::from(uv[0].raw()) * i64::from(span_x)) >> 16) as i32;
        let wy = min_y + span_y - ((i64::from(uv[1].raw()) * i64::from(span_y)) >> 16) as i32;
        Some(Vec2::from_ints(wx, wy))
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

    pub fn ui_mut(&mut self) -> &mut Ui {
        &mut self.hud.ui
    }

    pub fn resize(&mut self, viewport: Viewport) {
        self.hud.resize(viewport);
    }

    pub fn flip(&mut self, right: bool) {
        self.flipped = right;
    }

    /// How large the minimap is, whether it has a picture of the ground, and for how long it takes no
    /// order to move after the pointer came to it.
    pub fn set_minimap_looks(&mut self, is_large: bool, has_picture: bool, deaf_for: Duration) {
        self.minimap_is_large = is_large;
        self.minimap_is_bare = !has_picture;
        self.minimap_deaf_for = deaf_for;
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
        let selected_obs = snap
            .selected_unit
            .and_then(|id| frame.unit(id))
            .map(|u| u.observation());
        let local_seat = snap
            .viewpoint
            .focus
            .or(snap.authority.seat)
            .or_else(|| frame.players().first().map(|p| p.slot));
        let player = local_seat.and_then(|slot| frame.players().iter().find(|p| p.slot == slot));
        if snap.authority.seat.is_some() && snap.authority.seat == local_seat {
            let local = player.ok_or(Error::InvalidBinding("unknown local seat"))?;
            if local.gold().is_none() {
                return Err(Error::InvalidBinding("withheld local gold"));
            }
        }
        let can_command = snap.phase == Phase::Playing
            && snap.authority.seat.is_some()
            && snap.authority.seat == local_seat;
        let unit = selected_obs.or_else(|| {
            local_seat
                .and_then(|slot| frame.hero(slot))
                .map(|hero| hero.observation())
        });
        let unit_player = unit
            .and_then(|u| u.owner)
            .and_then(|slot| frame.players().iter().find(|p| p.slot == slot))
            .or_else(|| selected_obs.is_none().then_some(player).flatten());
        let inspected_seat = unit_player.map(|p| p.slot).or(local_seat);
        let unit_can_command = snap.phase == Phase::Playing
            && snap
                .authority
                .seat
                .is_some_and(|seat| unit.is_some_and(|u| frame.unit_controllable_by(u, seat)));
        if let Some(seat) = inspected_seat {
            let dead_kit = unit
                .is_none()
                .then(|| player.and_then(|p| p.kit()))
                .flatten();
            self.slots(frame, seat, unit, dead_kit, unit_can_command)?;
        } else {
            self.controls.clear();
            self.abilities.clear();
        }
        if let Some(board) = &mut self.scores {
            score_rows(
                board,
                &self.hud.ui,
                &mut self.hero_names,
                &self.item_icons,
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
        self.read_chat(snap, frame)?;
        if snap.authority.seek.is_some() && self.chat_active {
            self.close_chat();
        }
        let chat_draft = if self.chat_active && !self.chat_draft.is_empty() {
            Some(PlayerText::new(&self.chat_draft)?)
        } else {
            None
        };

        self.read_feed(snap, frame)?;

        let courier = match player {
            Some(active_player) => {
                let hero_icon = self.hero_portraits.get(&active_player.hero).cloned();
                self.controls.courier(
                    frame,
                    active_player,
                    can_command,
                    hero_icon,
                    self.keys.as_ref(),
                    can_command && self.transport.paused,
                )?
            }
            None => None,
        };
        let bosses = controls::compute_boss_timers(frame);
        let (death, glyph, scan) = if can_command && let Some(active_player) = player {
            (
                self.controls.death(frame, active_player, true)?,
                self.controls.glyph(frame)?,
                self.controls.scan(frame, active_player)?,
            )
        } else {
            self.controls.clear();
            let death = match player {
                Some(active_player) => self.controls.death(frame, active_player, false)?,
                None => None,
            };
            let glyph = player
                .and_then(|p| frame.glyph_for(p.team))
                .map(|g| hud::TeamAbility {
                    action: None,
                    charges: g.charges.map(u16::from),
                    active: !g.active_for.is_zero(),
                    recharging: None,
                });
            let scan = frame.scan().map(|s| hud::TeamAbility {
                action: None,
                charges: Some(u16::from(s.charges)),
                ..Default::default()
            });
            (death, glyph, scan)
        };
        let squad = self.squad.view(snap.squad, frame);
        let mut top = scoreboard(frame)?;
        top.alt_pressed = self.alt_held;
        self.bind_topbar_slots(&mut top, frame, inspected_seat)?;
        self.collect_buffs(frame, unit);
        let displayed_hero = match unit {
            Some(actor) => actor.hero,
            None => unit_player.map(|p| p.hero),
        };
        let portrait = displayed_hero.and_then(|hero| {
            self.hud_portraits
                .get(&hero)
                .or_else(|| self.hero_portraits.get(&hero))
                .cloned()
        });
        let hero_def = displayed_hero.and_then(dotaoss_core::hero_def);
        let hero_class = hero_def.map(|d| d.key);
        let has_innate = displayed_hero.is_some_and(|hero| bar::innate_of(hero).is_some());
        let upgrades = tooltip::HeroBonusContext::from_views(frame, unit_player, unit);
        let (scepter, shard) = aghs::shown(&self.scripts, &upgrades);
        let map = self.build_minimap(frame, snap.authority.seat, snap.at);
        let shop_seat = snap.authority.seat.or(inspected_seat);
        let own_hero = shop_seat.and_then(|seat| frame.own_hero_entity(seat));
        // The demo gives to the heroes of its players. With an illusion or a courier selected, what is
        // taken goes to the player's own hero.
        let served = unit.and_then(|unit| Some((unit, frame.seat_of(unit)?)));
        let own = own_hero.and_then(|id| Some((frame.unit(id)?.observation(), player?)));
        let served = served
            .or(own)
            .filter(|_| can_command && frame.is_hero_demo());
        let recipient =
            served.map(|(unit, _)| shop::Recipient::new(unit, Some(unit.id) == own_hero));
        let purse = served.map(|(_, buyer)| buyer).or(player);
        let gold = purse.and_then(|p| p.gold()).unwrap_or(0);
        self.shop
            .watch_crafters(frame, &self.minimap_icons, &self.item_icons);
        self.shop.sync(
            frame,
            shop_seat,
            can_command,
            quotes,
            &self.item_icons,
            recipient,
        )?;
        let shop_toggle = self.shop.toggle_action();
        if self.hotkeys_dirty || self.last_hotkey_commandable != Some(can_command) {
            let keys = self.keys.as_ref();
            self.hud.ui.bind_hotkeys(|name| {
                if !can_command {
                    return None;
                }
                keys?.chord_for_action(name).map(|c| c.display())
            })?;
            self.hotkeys_dirty = false;
            self.last_hotkey_commandable = Some(can_command);
        }
        let talents_of = TalentsOf::shown(frame, unit, unit_player);
        // One that was opened ahead of the first picture stays open for the hero on it.
        let is_another = self.talents_of.is_some() && self.talents_of != talents_of;
        if is_another || talents_of.is_none() {
            self.talent_open = false;
            self.talent_offers = false;
        }
        self.talents_of = talents_of;
        // One's own hero learns while it is dead as well.
        let is_own = talents_of.is_some_and(|of| of.seat.is_some() && of.seat == local_seat);
        let can_learn = if is_own {
            can_command
        } else {
            unit_can_command
        };
        self.can_learn_talents = talents_of.is_some() && can_learn;
        let mut talents = self.build_talents(frame, talents_of, can_learn);
        self.talent_picks = talent_picks(&talents);
        for (key, pick) in talents.pick_keys.iter_mut().zip(&self.talent_picks) {
            *key = key.take().filter(|_| pick.is_some());
        }
        // Once the last choice is made, the tree closes. It can still be opened to look at.
        let offers = self.talent_picks.iter().any(Option::is_some);
        if self.talent_offers && !offers {
            self.talent_open = false;
            talents.open = false;
        }
        self.talent_offers = offers && talents.open;
        let transport = self.build_transport(snap, frame, player);
        let hero_demo = self.hero_demo.build_view(
            &self.hud.ui,
            &self.hero_portraits,
            self.shown,
            hero_demo::HeroDemoFrame {
                snap,
                frame,
                player,
                unit,
                faces: &self.hud_portraits,
            },
        );
        let item_art = self.item_art(unit);
        let mut items = if let Some(actor) = unit {
            inventory(
                &actor.items,
                actor.town_portal.as_ref(),
                actor.neutral.as_ref(),
                actor.mana,
                frame.rate(),
                item_art,
            )?
        } else if let Some(kit) = player.and_then(|p| p.kit()) {
            inventory(
                &kit.items,
                kit.town_portal.as_ref(),
                kit.neutral.as_ref(),
                player.and_then(|p| p.kit_mana()).unwrap_or(0),
                frame.rate(),
                item_art,
            )?
        } else {
            hud::Inventory::default()
        };
        let user = unit.zip(inspected_seat).filter(|_| unit_can_command);
        self.arm_items(&mut items, frame, user)?;
        let stash = self.see_items(&mut items, frame, user)?;
        let chooser = player.zip(unit).filter(|_| unit_can_command);
        let upgrade_picker = self.build_upgrade_picker(frame, chooser);
        let choose_upgrade = self.badge_action();
        let spell_card = self.build_spell_card(unit);
        let tip = self.resolve_tooltip(frame, player, unit);
        let mut shop = self.shop.view();
        let tick = frame.header().tick;
        let hz = u32::from(frame.rate().per_second()).max(1);
        shop.quickbuy.buyback = player.and_then(|p| {
            let bb = buyback_state(p, tick, hz)?;
            Some(hud::QuickBuyBuyback {
                surplus: bb.surplus,
                cooldown_seconds: bb.cooldown_seconds,
                can_buyback: bb.ready,
                unit_dead: !p.respawn_left.is_zero(),
            })
        });
        let unit_name = hero_def
            .map(|d| d.key)
            .or_else(|| unit.and_then(|u| u.template.and_then(|t| t.key())))
            .and_then(|key| self.hud.ui.token(key).ok())
            .map(UiText::Token);
        let quick_stats = player.map(|p| {
            let (last_hits, denies) = p
                .creep_score()
                .map_or((0, 0), |score| (score.last_hits, score.denies));
            hud::QuickStats {
                kills: p.kills,
                deaths: p.deaths,
                assists: p.assists,
                last_hits,
                denies,
            }
        });
        let hero_stats = match (unit_player, unit) {
            (Some(p), Some(actor))
                if frame.seat_of(actor).is_some_and(|seat| seat.slot == p.slot) =>
            {
                Some(stats(
                    actor,
                    p,
                    sheet(actor, (self.stat_parts)(actor)),
                    unit_lifetime(actor, hz, &self.lifetime_effects),
                ))
            }
            (_, Some(actor)) => {
                let script = self.minimap_marks.script(actor);
                let level = script.and_then(|script| script.level);
                Some(unit_stats(
                    actor,
                    sheet(actor, (self.stat_parts)(actor)),
                    level,
                    unit_lifetime(actor, hz, &self.lifetime_effects),
                ))
            }
            (Some(p), None) if !p.respawn_left.is_zero() => Some(dead_stats(p)),
            _ => None,
        };
        let unit_dead = death.is_some() || hero_stats.as_ref().is_some_and(|h| h.dead);
        let local_player = snap
            .authority
            .seat
            .and_then(|slot| frame.players().iter().find(|p| p.slot == slot))
            .or_else(|| {
                let Perspective::Team(team) = snap.viewpoint.perspective else {
                    return None;
                };
                player.filter(|p| p.team == team)
            });
        let local_hero_dead = local_player.is_some_and(|p| !p.respawn_left.is_zero());
        // Match Dota 7029 `CDOTA_Hud_ChannelBar`: only show for an explicitly selected unit, a
        // local/focused player hero, or team-perspective playback — never for an unselected
        // free-camera spectator (`GetLocalPlayerPortraitUnit()` returns null). `channel_bar()`
        // itself checks `actor.hp > 0`, so a dead local hero inspecting a living channeling ally
        // still sees that ally's channel bar.
        let channel_unit = selected_obs.or_else(|| {
            (local_player.is_some() || snap.viewpoint.focus.is_some())
                .then_some(unit)
                .flatten()
        });
        let channel_bar = channel_unit.and_then(|actor| self.channel_bar(frame, actor, hz));
        let facts = hud::HudFacts {
            tooltip: tip.as_ref(),
            shop,
            chat: hud::ChatView {
                active: self.chat_active,
                target: self.chat_channel,
                draft: chat_draft,
                submit: None,
                messages: &self.messages,
            },
            kills: &self.kills,
            news: &self.news,
            paused: paused(snap),
            map,
            scoreboard: self.scores.as_ref(),
            controls: hud::HudControls {
                courier,
                death,
                unit_dead,
                local_hero_dead,
                glyph,
                scan,
                bosses,
                end: winner.map(|winner| hud::GameEnd {
                    winner,
                    continue_action: Some(ActionId::new(MENU_DASHBOARD_KEY, 1)),
                    signout_delayed: false,
                }),
                shop: shop_toggle,
                dashboard: Some(ActionId::new(MENU_DASHBOARD_KEY, 1)),
                settings: Some(ActionId::new(MENU_SETTINGS_KEY, 1)),
                scoreboard: Some(ActionId::new(MENU_SCOREBOARD_KEY, 1)),
            },
            gold,
            flipped: self.flipped,
            is_colorblind: self.colorblind,
            minimap_is_large: self.minimap_is_large,
            minimap_is_bare: self.minimap_is_bare,
            notice: self.notice.as_ref(),
            unready: self.unready.as_ref(),
            channel_bar,
            abilities: &self.abilities,
            inventory: items,
            handling: self.items.handling(self.item_art(unit)),
            stash,
            hero: hero_stats,
            portrait,
            unit_name,
            quick_stats,
            hero_class,
            is_no_hero: hero_class.is_none(),
            scepter,
            shard,
            choose_upgrade,
            upgrade_picker: upgrade_picker.as_ref(),
            spell_card: spell_card.as_ref(),
            upgrade_options: [upgrades.growth.scepter_option, upgrades.growth.shard_option],
            madstone: unit_player.and_then(|player| {
                let seconds = neutrals::game_seconds(frame);
                neutrals::madstone(player, frame.perspective().viewer(), seconds)
            }),
            has_innate: Some(has_innate),
            buffs: &self.buffs,
            squad,
            top,
            talents,
            transport,
            hero_demo,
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

    fn channel_bar(
        &self,
        frame: &WorldFrame<'_>,
        actor: &UnitView,
        hz: u32,
    ) -> Option<hud::ChannelBar> {
        resolve_channel_bar(frame, actor, hz, &self.ability_icons, &self.item_icons)
    }

    fn build_transport(
        &mut self,
        snap: &MatchSnapshot<'_>,
        frame: &WorldFrame<'_>,
        player: Option<&PlayerView>,
    ) -> hud::TransportView {
        let auth = snap.authority;
        let visible =
            auth.pause == PauseRight::Local || auth.seek.is_some() || auth.perspectives.count() > 1;
        let tick = frame.header().tick;
        let range = auth.seek.map(|(lo, hi)| (lo.index(), hi.index().max(tick)));
        self.transport.paused = snap.playback.is_some_and(|p| p.paused);
        self.transport.tick = tick;
        self.transport.range = range;
        self.transport.rate_hz = frame.rate().per_second();
        if !visible {
            self.transport.scrubbing = false;
            return hud::TransportView::default();
        }
        let progress = range.map(|(lo, hi)| {
            let span = hi.saturating_sub(lo);
            if span == 0 {
                Ratio::ZERO
            } else {
                Ratio::fraction(tick.saturating_sub(lo).min(span), span).unwrap_or(Ratio::ONE)
            }
        });
        let perspective = match snap.viewpoint.perspective {
            Perspective::Team(Team::Radiant) => hud::TransportPerspective::Radiant,
            Perspective::Team(Team::Dire) => hud::TransportPerspective::Dire,
            Perspective::Spectator | Perspective::Team(_) => hud::TransportPerspective::Spectator,
        };
        let allow_radiant = auth.perspectives.contains(Perspective::Team(Team::Radiant));
        let allow_dire = auth.perspectives.contains(Perspective::Team(Team::Dire));
        let allow_spectator = auth.perspectives.contains(Perspective::Spectator);
        let focus_portrait = player.and_then(|p| self.hero_portraits.get(&p.hero).cloned());
        let focus_name = player.and_then(|p| {
            let seat_name = snap
                .lobby
                .seats
                .iter()
                .find(|s| s.slot == p.slot)
                .map(|s| s.name.as_str())
                .filter(|s| !s.is_empty());
            if let Some(name) = seat_name {
                return PlayerText::new(name).ok().map(UiText::Player);
            }
            let key = dotaoss_core::hero_def(p.hero)?.key;
            self.hud.ui.token(key).ok().map(UiText::Token)
        });
        let rev = self.transport.revision;
        let can_pause = auth.pause == PauseRight::Local;
        let can_seek = range.is_some();
        let can_rate = auth.rate;
        let speed_quarters = snap
            .playback
            .map_or(Speed::Normal.quarters(), |p| p.speed.quarters());
        self.transport.speed_quarters = speed_quarters;
        let speed_steps = core::array::from_fn(|i| {
            can_rate.then(|| ActionId::new(TRANSPORT_SPEED_BASE + i as u32, rev))
        });
        hud::TransportView {
            visible: true,
            collapsed: self.transport.collapsed || self.shop_open(),
            toggle_collapsed: Some(ActionId::new(TRANSPORT_COLLAPSE_KEY, rev)),
            can_pause,
            can_seek,
            can_rate,
            paused: self.transport.paused,
            speed_quarters,
            progress,
            perspective,
            player_perspective: snap.viewpoint.focus.is_some(),
            allow_radiant,
            allow_dire,
            allow_spectator,
            focus_name,
            focus_portrait,
            play_pause: can_pause.then(|| ActionId::new(TRANSPORT_PLAY_PAUSE_KEY, rev)),
            skip_back_60: can_seek.then(|| ActionId::new(TRANSPORT_SKIP_BACK_60_KEY, rev)),
            skip_back_10: can_seek.then(|| ActionId::new(TRANSPORT_SKIP_BACK_10_KEY, rev)),
            skip_fwd_10: can_seek.then(|| ActionId::new(TRANSPORT_SKIP_FWD_10_KEY, rev)),
            skip_fwd_60: can_seek.then(|| ActionId::new(TRANSPORT_SKIP_FWD_60_KEY, rev)),
            speed_less: can_rate.then(|| ActionId::new(TRANSPORT_SPEED_LESS_KEY, rev)),
            speed_more: can_rate.then(|| ActionId::new(TRANSPORT_SPEED_MORE_KEY, rev)),
            speed_steps,
            persp_radiant: allow_radiant.then(|| ActionId::new(TRANSPORT_PERSP_RADIANT_KEY, rev)),
            persp_dire: allow_dire.then(|| ActionId::new(TRANSPORT_PERSP_DIRE_KEY, rev)),
            persp_spectator: allow_spectator.then(|| ActionId::new(TRANSPORT_PERSP_SPEC_KEY, rev)),
            scrubber: can_seek.then(|| ActionId::new(TRANSPORT_SCRUBBER_KEY, rev)),
        }
    }

    fn seek_from_ratio(&self, frac: Ratio) -> Option<Input> {
        let (lo, hi) = self.transport.range?;
        let span = u64::from(hi.saturating_sub(lo));
        let delta = ((frac.raw().clamp(0, 65536) as u64 * span + 32768) >> 16) as u32;
        Some(Input::Transport(Control::Seek(Tick::new(
            lo.saturating_add(delta).min(hi),
        ))))
    }

    fn resolve_tooltip(
        &self,
        frame: &WorldFrame<'_>,
        player: Option<&PlayerView>,
        unit: Option<&UnitView>,
    ) -> Option<hud::Tooltip> {
        // The menu takes the place of what is told of its button.
        if self.controls.courier_menu || self.items.is_menu_open() {
            return None;
        }
        let art = tooltip::TooltipArt {
            ability_icons: &self.ability_icons,
            item_icons: &self.item_icons,
            carried: self.item_art(unit),
            hero_faces: &self.hero_portraits,
            ability_hosts: &self.ability_hosts,
            ability_buttons: &self.ability_buttons,
            abilities: &self.abilities,
            item_hosts: &self.item_hosts,
            item_buttons: &self.item_buttons,
            shop: &self.shop,
            scripts: &self.scripts,
            keys: self.keys.as_ref(),
            flipped: self.flipped,
            alt_held: self.alt_held,
        };
        tooltip::resolve(&self.hud, frame, player, unit, &art)
    }

    fn build_talents(
        &self,
        frame: &WorldFrame<'_>,
        of: Option<TalentsOf>,
        can_command: bool,
    ) -> hud::TalentTreeView {
        let Some(of) = of else {
            return hud::TalentTreeView::default();
        };
        let talent_keys: [&'static str; 8] =
            if let Some(keys) = dotaoss_core::hero_talent_keys(of.hero) {
                *keys
            } else if let Some(tree) = dotaoss_core::hero_def(of.hero).and_then(|d| d.talents) {
                core::array::from_fn(|i| tree[i].key())
            } else {
                return hud::TalentTreeView::default();
            };
        let mut told = frame.shop_view().talents.iter();
        let tv = told.find(|told| Some(told.slot) == of.seat);
        let learned = tv.map_or(Default::default(), |t| t.learned);
        let may_learn = tv.and_then(|t| t.may_learn).unwrap_or_default();
        let attr_level = tv.map_or(0, |t| t.attribute_bonus);
        let attr_avail = tv
            .and_then(|t| t.may_learn_attribute_bonus)
            .unwrap_or(false);
        let hovered_branch = self.hud.ui.hovered().is_some_and(|mut cur| {
            let Some(sb) = self.hud.stat_branch_panel() else {
                return false;
            };
            loop {
                if cur == sb {
                    return true;
                }
                let Some(parent) = self.hud.ui.panel(cur).ok().and_then(|row| row.parent) else {
                    return false;
                };
                cur = parent;
            }
        });
        let make_choice = |slot: TalentSlot| -> hud::TalentChoice {
            let slot_idx = slot.index();
            let key = talent_keys[usize::from(slot_idx)];
            let token_key = format!("DOTA_Tooltip_ability_{key}");
            let name = self.hud.ui.token(&token_key).ok();
            let specials = tooltip::talent_specials_from_core(of.hero, key);
            let is_learned = learned.has(slot);
            let is_learnable = may_learn.has(slot);
            let action = (can_command && is_learnable).then(|| {
                ActionId::new(TALENT_SLOT_BASE + u32::from(slot_idx), self.talent_revision)
            });
            hud::TalentChoice {
                name,
                specials,
                learned: is_learned,
                learnable: is_learnable,
                action,
            }
        };
        let tiers = [
            hud::TalentTier {
                left: make_choice(TalentSlot::of::<0>()),
                right: make_choice(TalentSlot::of::<1>()),
            },
            hud::TalentTier {
                left: make_choice(TalentSlot::of::<2>()),
                right: make_choice(TalentSlot::of::<3>()),
            },
            hud::TalentTier {
                left: make_choice(TalentSlot::of::<4>()),
                right: make_choice(TalentSlot::of::<5>()),
            },
            hud::TalentTier {
                left: make_choice(TalentSlot::of::<6>()),
                right: make_choice(TalentSlot::of::<7>()),
            },
        ];
        // Build 7029 fills the trunk from the first level to the last that opens a talent.
        let level = frame.players().iter().find(|p| Some(p.slot) == of.seat);
        let level = level.map_or(1, |player| player.level);
        let risen = level.min(TRUNK_TOP_LEVEL).saturating_sub(1);
        let progress = Ratio::fraction(u32::from(risen), u32::from(TRUNK_TOP_LEVEL - 1));
        let hotkey = can_command
            .then(|| {
                self.keys
                    .as_ref()?
                    .chord_for_action("LearnStats")
                    .map(|c| c.display())
            })
            .flatten();
        let any_learnable =
            attr_avail || tiers.iter().any(|t| t.left.learnable || t.right.learnable);
        hud::TalentTreeView {
            has_tree: true,
            open: self.talent_open,
            hover_preview: hovered_branch,
            toggle_action: Some(ActionId::new(TALENT_TOGGLE_KEY, self.talent_revision)),
            tiers,
            level_progress: progress,
            attribute_bonus_level: attr_level,
            attribute_bonus_available: attr_avail,
            attribute_bonus_action: (can_command && attr_avail)
                .then(|| ActionId::new(TALENT_ATTR_KEY, self.talent_revision)),
            pick_keys: TALENT_PICK_ACTIONS.map(|action| {
                let chord = self.keys.as_ref()?.chord_for_action(action)?;
                PlayerText::new(&chord.display()).ok().map(UiText::Player)
            }),
            show_hotkey: self.learn_held && any_learnable && hotkey.is_some(),
            hotkey,
        }
    }

    fn resolve_effect_icon(
        &self,
        actor: &UnitView,
        effect: &EffectView,
        key: &str,
    ) -> Option<Image> {
        if let Some(inf) = effect.inflictor {
            let direct = match inf {
                Inflictor::Ability(ab) => self.ability_icons.get(&ab).cloned(),
                Inflictor::Item(it) => self.item_icons.get(&it).cloned(),
                Inflictor::MapRule(src) => match src {
                    MapRuleSource::FountainAura => self.buff_icons.fountain.clone(),
                    MapRuleSource::TowerGuard => self.buff_icons.tower_guard.clone(),
                    MapRuleSource::BackdoorProtection => self.buff_icons.backdoor.clone(),
                    MapRuleSource::Fortified => self.buff_icons.fortified.clone(),
                    MapRuleSource::OutpostGuard => self.buff_icons.outpost.clone(),
                },
            };
            if direct.is_some() {
                return direct;
            }
        }
        let stem = modifier_stem(key);
        if let Some(ab) = AbilityId::from_key(stem)
            && let Some(img) = self.ability_icons.get(&ab)
        {
            return Some(img.clone());
        }
        if let Some(it) = dotaoss_core::item_by_key(stem)
            .or_else(|| dotaoss_core::item_by_key(&format!("item_{stem}")))
            && let Some(img) = self.item_icons.get(&it)
        {
            return Some(img.clone());
        }
        for ab in &actor.abilities {
            if let Some(def) = dotaoss_core::ability_def(ab.id)
                && !def.key.is_empty()
                && (stem.starts_with(def.key) || def.key.starts_with(stem))
                && let Some(img) = self.ability_icons.get(&ab.id)
            {
                return Some(img.clone());
            }
        }
        if let Some(hero_id) = actor.hero
            && let Some(hdef) = dotaoss_core::hero_def(hero_id)
            && let Some(innate) = hdef.innate
            && let Some(img) = self.ability_icons.get(&innate)
        {
            return Some(img.clone());
        }
        self.buff_icons.innate.clone()
    }

    fn collect_buffs(&mut self, frame: &WorldFrame<'_>, unit: Option<&UnitView>) {
        self.buffs.clear();
        let Some(actor) = unit else { return };
        for effect in bar::effects(actor, frame.orbs()) {
            let Some(def) = dotaoss_core::effect_def(effect.id) else {
                continue;
            };
            let icon = self.resolve_effect_icon(actor, effect, def.key);
            let duration = effect
                .time
                .and_then(|t| Ratio::fraction(t.left.count(), t.total.count()));
            // Dota 7029 displays damage barrier remaining amounts on the health bar overlay, not as
            // a stack badge over the buff icon (Pavise, Pipe, Aphotic Shield, etc.).
            let is_barrier_amount = actor
                .barriers
                .iter()
                .any(|b| b.effect == Some(effect.id) && Some(b.remaining) == effect.stacks);
            self.buffs.push(hud::BuffSlot {
                icon,
                harmful: def.harmful,
                stacks: if is_barrier_amount {
                    None
                } else {
                    effect.stacks
                },
                duration,
                undispellable: !def.dispellable && !def.strong_dispellable,
            });
        }
    }

    fn build_minimap(
        &mut self,
        frame: &WorldFrame<'_>,
        own_seat: Option<SlotId>,
        at: Instant,
    ) -> Option<Arc<hud::Minimap>> {
        let terrain = self.minimap.as_ref()?;
        self.pings
            .retain(|p| at.nanos().saturating_sub(p.at.nanos()) < PING_DURATION_NANOS);
        let mut markers = Vec::new();
        let mut pings = Vec::new();
        let mut fog = None;
        if let Some([min_x, min_y, span_x, span_y]) = self.map_bounds
            && span_x > 0
            && span_y > 0
        {
            let span_x_i64 = i64::from(span_x);
            let span_y_i64 = i64::from(span_y);
            let half_map = gemdota_assets::constants::MINIMAP_SIZES.half_map;
            let project = |pos: Vec2| -> Option<[Ratio; 2]> {
                let wx = i64::from(pos.x.to_int());
                let wy = i64::from(pos.y.to_int());
                // What stands beyond the edge of the map is marked on it.
                let within = |at: i64, span: i64| {
                    let half = (span / 2).min(half_map);
                    at.clamp(span / 2 - half, span / 2 + half) as u32
                };
                let nx = within(wx - i64::from(min_x), span_x_i64);
                let ny = within(i64::from(min_y) + span_y_i64 - wy, span_y_i64);
                Some([
                    Ratio::fraction(nx, span_x_i64 as u32)?,
                    Ratio::fraction(ny, span_y_i64 as u32)?,
                ])
            };
            let snap_view = frame.shop_view();
            fog.clone_from(&self.minimap_fog);

            use gemdota_assets::constants::{
                MINIMAP_RADAR_CLEAR_RGBA, MINIMAP_RADAR_FOUND_RGBA, MINIMAP_TELEPORT_RGBA,
            };
            let ping = self.minimap_marks.icons.get("minimap_ping").cloned();
            let map = dotaoss_core::map_of(frame.map_id());
            let viewer_team = own_seat
                .and_then(|seat| frame.players().iter().find(|p| p.slot == seat))
                .map(|p| p.team)
                .or_else(|| own_seat.and(snap_view.viewer));
            let viewer = minimap::Viewer {
                team: viewer_team,
                is_colorblind: self.colorblind,
            };
            let marks = &self.minimap_marks;
            let is_dark = |at: [Ratio; 2]| {
                fog.as_ref()
                    .is_some_and(|fog: &Arc<hud::MinimapFog>| fog.covers(at))
            };
            let per_second = i64::from(dotaoss_proto::TickRate::DOTA.per_second());
            let clock = (frame.game_time().micros() * per_second).div_euclid(1_000_000);
            let is_seen = |at| fog.as_ref().zip(project(at)).map(|(_, at)| !is_dark(at));
            let bosses = minimap::unseen_bosses(frame);
            let runes = &snap_view.runes;
            let expected = self
                .rune_memory
                .expected(map.rune_spots, runes, clock, is_seen);
            markers.extend(marks.markers(
                snap_view,
                viewer,
                map,
                (clock, &expected, &bosses),
                project,
                is_dark,
            ));

            // 3. Visible heroes (top paint layer).
            let HeroMarks {
                usual,
                alternate,
                size,
            } = self.hero_marks;
            let mark = if self.alt_held { alternate } else { usual };
            let is_own = |player: &PlayerView| own_seat == Some(player.slot);
            let mut players: Vec<_> = frame.players().iter().collect();
            players.sort_by_key(|player| is_own(player));
            for player in players {
                let Some(place) = minimap::place_of(frame.players(), player.slot) else {
                    continue;
                };
                for hero in frame.bodies_of(player.slot) {
                    let unit = hero.observation();
                    let hero = minimap::ShownHero {
                        unit,
                        place,
                        is_own: is_own(player),
                        face: self.minimap_icons.get(&player.hero).cloned(),
                    };
                    if let Some(center) = project(unit.pos) {
                        markers.extend(marks.hero(hero, viewer, (mark, size), center));
                    }
                }
            }

            // 4. Active user pings + Scan radars + active Teleports (UiTime-driven animation).
            for p in &self.pings {
                if let Some(center) = project(p.world) {
                    let elapsed = at.nanos().saturating_sub(p.at.nanos());
                    let prog = Ratio::fraction(
                        (elapsed / 1000).min(u64::from(u32::MAX)) as u32,
                        (PING_DURATION_NANOS / 1000) as u32,
                    )
                    .unwrap_or(Ratio::ONE);
                    pings.push(hud::MinimapPing {
                        center,
                        icon: ping.clone(),
                        color: p.color,
                        progress: prog,
                    });
                }
            }
            for radar in frame.radars() {
                if let Some(center) = project(radar.at) {
                    let color = if radar.found {
                        MINIMAP_RADAR_FOUND_RGBA
                    } else {
                        MINIMAP_RADAR_CLEAR_RGBA
                    };
                    let phase = ((at.nanos() / 1_000_000) % 1000) as u32;
                    pings.push(hud::MinimapPing {
                        center,
                        icon: ping.clone(),
                        color,
                        progress: Ratio::fraction(phase, 1000).unwrap_or(Ratio::ZERO),
                    });
                }
            }
            for tp in &snap_view.teleports {
                if let Some(center) = project(tp.destination) {
                    let phase = ((at.nanos() / 1_000_000) % 1000) as u32;
                    pings.push(hud::MinimapPing {
                        center,
                        icon: ping.clone(),
                        color: MINIMAP_TELEPORT_RGBA,
                        progress: Ratio::fraction(phase, 1000).unwrap_or(Ratio::ZERO),
                    });
                }
            }
        }
        Some(Arc::new(hud::Minimap {
            terrain: terrain.clone(),
            sight: None,
            fog,
            bare_ground: self
                .minimap_is_bare
                .then_some(gemdota_assets::constants::MINIMAP_FOG.bare_lit),
            markers,
            pings,
            frustum: self.minimap_frustum,
            frustum_image: self.minimap_marks.camera.clone(),
        }))
    }

    fn slots(
        &mut self,
        frame: &WorldFrame<'_>,
        seat: dotaoss_proto::SlotId,
        actor: Option<&UnitView>,
        dead_kit: Option<&dotaoss_proto::Kit>,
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
        let ability_slice: &[dotaoss_proto::AbilityView] = match (actor, dead_kit) {
            (Some(unit), _) => &unit.abilities,
            (None, Some(kit)) => &kit.abilities,
            (None, None) => &[],
        };
        let unit_mana = actor.map_or(0, |u| u.mana);
        let player = frame.shop_view().player(seat);
        let hero = match actor {
            Some(unit) => unit.hero,
            None => player.map(|player| player.hero),
        };
        let upgrades = tooltip::HeroBonusContext::from_views(frame, player, actor);
        let mut slots = bar::buttons(hero, ability_slice);
        self.abilities.clear();
        for (index, button) in self.buttons.iter_mut().enumerate() {
            let visible = slots.next();
            let binding = if can_command && let Some(unit) = actor {
                visible.and_then(|(slot, _)| {
                    let slot =
                        CastSlot::Ability(u8::try_from(slot).ok().and_then(AbilitySlot::new)?);
                    Binding::at(frame.shop_view(), unit, seat, slot)
                })
            } else {
                None
            };
            button.bind(binding, changed_feed)?;
            if let Some((slot, a)) = visible {
                let level = a.level.unwrap_or(0);
                let learned = level > 0;
                let cost = a.mana_cost().unwrap_or(0);
                let displayed_cost = if learned { cost } else { 0 };
                let can_level_up = can_command && actor.is_some() && a.learnable() == Some(true);
                let by_key = learned && !a.passive || self.learn_held && can_level_up;
                let hotkey = if by_key && can_command && actor.is_some() {
                    let is_ult = dotaoss_core::ability_def(a.id).is_some_and(|def| def.ultimate);
                    hotkey(
                        self.keys.as_ref(),
                        if is_ult {
                            AbilityKeybind::Ultimate
                        } else {
                            AbilityKeybind::Slot(slot as u8)
                        },
                    )
                } else {
                    None
                };
                let automatic = dotaoss_core::ability_def(a.id).and_then(|def| {
                    let alternate = actor.and_then(|unit| {
                        dotaoss_core::unit_ability_alternate_action(frame.shop_view(), unit, a)
                    });
                    let by_itself = def.behavior.has(dotaoss_core::Behavior::AUTOCAST);
                    (alternate == Some(AlternateAction::ToggleAuto)).then_some(if by_itself {
                        hud::Automatic::Cast
                    } else {
                        hud::Automatic::Alternate
                    })
                });
                let aiming = actor.is_some_and(|unit| {
                    u8::try_from(slot)
                        .ok()
                        .and_then(AbilitySlot::new)
                        .is_some_and(|slot| {
                            self.pending_slot == Some((Some(unit.id), CastSlot::Ability(slot)))
                        })
                });
                self.abilities.push(hud::AbilitySlot {
                    content: hud::AbilityId::new(u32::from(a.id.0) + 1),
                    enabled: actor.is_some() && !a.passive && a.enabled() != Some(false),
                    passive: a.passive,
                    learned,
                    level,
                    max_level: a.max_level,
                    can_level_up,
                    learn_action: can_level_up
                        .then(|| ActionId::new(LEARN_ABILITY_BASE + slot as u32, button.revision)),
                    insufficient_mana: learned && actor.is_some() && cost > unit_mana,
                    mana_cost: displayed_cost
                        .try_into()
                        .map_err(|_| Error::Limit("ability mana cost"))?,
                    cooldown: cooldown_view(a.cooldown(), frame.rate())?,
                    charges: (a.charges() > 0 || !a.charge_restore_left().is_zero())
                        .then_some(u16::from(a.charges())),
                    other_charges: None,
                    recharge: if let Some(cd) = a.charge_restore() {
                        Some(recharge(
                            cd.left.count(),
                            cd.total.count().max(cd.left.count()),
                            frame.rate(),
                        )?)
                    } else {
                        actor
                            .and_then(|unit| {
                                tooltip::charge_period(a, unit, &upgrades, frame.rate())
                            })
                            .map(|period| {
                                recharge(a.charge_restore_left().count(), period, frame.rate())
                            })
                            .transpose()?
                    },
                    icon: match bar::placeholder(hero, slot) {
                        Some(key) if bar::is_empty(a) => self.placeholder_icons.get(key),
                        _ => self.ability_icons.get(&a.id),
                    }
                    .cloned(),
                    action: (can_command && actor.is_some())
                        .then(|| ActionId::new(index as u32, button.revision)),
                    hotkey,
                    selected: (a.on && automatic.is_none()) || aiming,
                    automatic: automatic.map(|kind| (kind, a.on)),
                    waits_for_use: false,
                    muted: false,
                    inactive: false,
                    spell_card: spell_card::has_recipes(a.id).then(spell_card::toggle_action),
                });
            }
        }
        if slots.next().is_some() {
            return Err(Error::Limit("missing ability button"));
        }
        Ok(())
    }

    /// Let the player use what `inventory` shows of `actor`, by pointer and by key.
    fn arm_items(
        &mut self,
        inventory: &mut hud::Inventory,
        frame: &WorldFrame<'_>,
        actor: Option<(&UnitView, SlotId)>,
    ) -> Result<(), Error> {
        let stamp = frame.presented();
        let changed_feed = self.shown.is_some_and(|d| {
            let p = d.stamp;
            (p.match_id, p.viewer, p.epoch) != (stamp.match_id, stamp.viewer, stamp.epoch)
        });
        let shown = inventory.items.iter_mut();
        let shown = shown.chain([&mut inventory.teleport, &mut inventory.neutral]);
        for (index, (shown, button)) in shown.zip(&mut self.item_slots).enumerate() {
            let place = item_place(index);
            let binding = actor.zip(place).and_then(|((unit, seat), place)| {
                Binding::at(frame.shop_view(), unit, seat, CastSlot::Item(place))
            });
            button.bind(binding, changed_feed)?;
            let waits = binding.zip(actor).is_some_and(|(binding, (unit, _))| {
                binding.upgrade_to_choose(frame.players(), unit).is_some()
            });
            let usable = waits || binding.is_some_and(|binding| binding.aim.is_some());
            shown.waits_for_use = waits;
            shown.passive &= !waits;
            shown.enabled = usable;
            shown.selected |= actor.zip(place).is_some_and(|((unit, _), place)| {
                self.pending_slot == Some((Some(unit.id), CastSlot::Item(place)))
            });
            shown.action =
                binding.map(|_| ActionId::new(USE_ITEM_BASE + index as u32, button.revision));
            shown.hotkey = place
                .filter(|_| usable)
                .and_then(|place| hotkey(self.keys.as_ref(), AbilityKeybind::Item(place)));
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
                TOP_FOCUS_BASE + u32::from(player.slot.index()),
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
        self.pointer_with_modifiers(at, source, event, false, false)
    }

    pub fn pointer_with_modifiers(
        &mut self,
        at: Instant,
        source: Pointer,
        event: PointerEvent,
        shift: bool,
        alt: bool,
    ) -> Result<Option<HudPress>, Error> {
        if let Some(press) = self.carry(at, source, event)? {
            return Ok(press);
        }
        if matches!(event, PointerEvent::Lost) {
            self.transport.scrubbing = false;
            self.minimap_dragging = false;
            self.portrait_held = false;
        }
        if matches!(event, PointerEvent::Up(_)) {
            self.minimap_dragging = false;
            if core::mem::take(&mut self.portrait_held) {
                let _ = self.hud.ui.pointer(ui_time(at), source, event)?;
                return Ok(Some(HudPress::Portrait { held: false }));
            }
        }
        if let PointerEvent::Down(pt) = event
            && self.hud.is_on_portrait(pt)
        {
            let _ = self.hud.ui.pointer(ui_time(at), source, event)?;
            self.portrait_held = true;
            return Ok(Some(HudPress::Portrait { held: true }));
        }
        if let PointerEvent::Move(pt) = event
            && self.minimap_dragging
            && let Some(uv) = self.hud.nearest_minimap_uv(pt)
            && let Some(world) = self.minimap_uv_to_world(uv)
        {
            let _ = self.hud.ui.pointer(ui_time(at), source, event)?;
            return Ok(Some(HudPress::FocusWorld(world)));
        }
        if let PointerEvent::Up(_) = event
            && self.transport.scrubbing
        {
            self.transport.scrubbing = false;
            let _ = self.hud.ui.pointer(ui_time(at), source, event)?;
            return Ok(None);
        }
        if let PointerEvent::Move(pt) = event
            && self.transport.scrubbing
        {
            let _ = self.hud.ui.pointer(ui_time(at), source, event)?;
            if let Some(frac) = self.hud.scrubber_fraction(pt)
                && let Some(cmd) = self.seek_from_ratio(frac)
            {
                return Ok(Some(HudPress::Command(cmd)));
            }
            return Ok(None);
        }
        if let PointerEvent::Down(pt) = event
            && self.transport.range.is_some()
            && let Some(frac) = self.hud.scrubber_hit_fraction(pt)
        {
            let _ = self.hud.ui.pointer(ui_time(at), source, event)?;
            self.transport.scrubbing = true;
            if let Some(cmd) = self.seek_from_ratio(frac) {
                return Ok(Some(HudPress::Command(cmd)));
            }
            return Ok(None);
        }
        if let PointerEvent::Move(pt) = event {
            let is_on_it = self.hud.minimap_uv(pt).is_some();
            self.minimap_entered = is_on_it.then(|| self.minimap_entered.unwrap_or(at));
        }
        if let PointerEvent::Down(pt) | PointerEvent::Up(pt) = event
            && let Some(uv) = self.hud.minimap_uv(pt)
            && let Some(world) = self.minimap_uv_to_world(uv)
        {
            let _ = self.hud.ui.pointer(ui_time(at), source, event)?;
            if matches!(event, PointerEvent::Down(_)) {
                if alt || self.alt_held {
                    self.add_minimap_ping(at, world, gemdota_assets::constants::MINIMAP_PING_RGBA);
                    return Ok(Some(HudPress::MinimapPing(world)));
                }
                self.minimap_dragging = true;
                return Ok(Some(HudPress::FocusWorld(world)));
            }
            return Ok(None);
        }
        let Some(target) = self.hud.ui.pointer(ui_time(at), source, event)?.activate else {
            return Ok(None);
        };
        if let Some(action) = target.action {
            if !self.hud.ui.is_current(target) {
                return Ok(None);
            }
            if action.key() == MENU_DASHBOARD_KEY {
                return Ok(Some(HudPress::LeaveMatch));
            }
            if action.key() == MENU_SETTINGS_KEY {
                return Ok(Some(HudPress::OpenSettings));
            }
            if action.key() == MENU_SCOREBOARD_KEY {
                return Ok(Some(HudPress::ToggleScoreboard));
            }
            if let Some(press) = self.choose_item_entry(action) {
                return Ok(press);
            }
            if let Some(press) = self.press_upgrade_choice(action) {
                return Ok(press);
            }
            if let Some(press) = self.press_spell_card(action) {
                return Ok(Some(press));
            }
            if let Some(shown) = self.shown
                && let Some(press) = self.squad.press(action, shown.stamp, at, shift)
            {
                return Ok(press);
            }
            if let Some(press) = self.hero_demo.resolve_action(self.shown, action) {
                return Ok(Some(press));
            }
            if action.key() == TRANSPORT_COLLAPSE_KEY {
                self.transport.collapsed = !self.transport.collapsed;
                return Ok(Some(HudPress::HudStateChanged));
            }
            if action.key() == TRANSPORT_PLAY_PAUSE_KEY {
                let ctrl = if self.transport.paused {
                    Control::Resume
                } else {
                    Control::Pause
                };
                return Ok(Some(HudPress::Command(Input::Transport(ctrl))));
            }
            if matches!(
                action.key(),
                TRANSPORT_SKIP_BACK_60_KEY
                    | TRANSPORT_SKIP_BACK_10_KEY
                    | TRANSPORT_SKIP_FWD_10_KEY
                    | TRANSPORT_SKIP_FWD_60_KEY
            ) {
                if let Some((lo, hi)) = self.transport.range {
                    let hz = u32::from(self.transport.rate_hz.max(1));
                    let target_tick = match action.key() {
                        TRANSPORT_SKIP_BACK_60_KEY => {
                            self.transport.tick.saturating_sub(hz * 60).max(lo)
                        }
                        TRANSPORT_SKIP_BACK_10_KEY => {
                            self.transport.tick.saturating_sub(hz * 10).max(lo)
                        }
                        TRANSPORT_SKIP_FWD_10_KEY => {
                            self.transport.tick.saturating_add(hz * 10).min(hi)
                        }
                        _ => self.transport.tick.saturating_add(hz * 60).min(hi),
                    };
                    return Ok(Some(HudPress::Command(Input::Transport(Control::Seek(
                        Tick::new(target_tick),
                    )))));
                }
                return Ok(None);
            }
            if action.key() == TRANSPORT_SPEED_LESS_KEY {
                let target = hud::TRANSPORT_SPEED_QUARTERS
                    .iter()
                    .copied()
                    .rev()
                    .find(|&q| q < self.transport.speed_quarters)
                    .unwrap_or(hud::TRANSPORT_SPEED_QUARTERS[0]);
                if let Some(speed) = Speed::from_quarters(target) {
                    return Ok(Some(HudPress::Command(Input::Transport(Control::Rate(
                        speed,
                    )))));
                }
            }
            if action.key() == TRANSPORT_SPEED_MORE_KEY {
                let target = hud::TRANSPORT_SPEED_QUARTERS
                    .iter()
                    .copied()
                    .find(|&q| q > self.transport.speed_quarters)
                    .unwrap_or(
                        hud::TRANSPORT_SPEED_QUARTERS[hud::TRANSPORT_SPEED_QUARTERS.len() - 1],
                    );
                if let Some(speed) = Speed::from_quarters(target) {
                    return Ok(Some(HudPress::Command(Input::Transport(Control::Rate(
                        speed,
                    )))));
                }
            }
            if let Some(step) = action.key().checked_sub(TRANSPORT_SPEED_BASE)
                && let Some(&quarters) = hud::TRANSPORT_SPEED_QUARTERS.get(step as usize)
                && let Some(speed) = Speed::from_quarters(quarters)
            {
                return Ok(Some(HudPress::Command(Input::Transport(Control::Rate(
                    speed,
                )))));
            }
            if action.key() == TRANSPORT_PERSP_RADIANT_KEY {
                return Ok(Some(HudPress::Command(Input::Perspective(
                    Perspective::Team(Team::Radiant),
                ))));
            }
            if action.key() == TRANSPORT_PERSP_DIRE_KEY {
                return Ok(Some(HudPress::Command(Input::Perspective(
                    Perspective::Team(Team::Dire),
                ))));
            }
            if action.key() == TRANSPORT_PERSP_SPEC_KEY {
                return Ok(Some(HudPress::Command(Input::Perspective(
                    Perspective::Spectator,
                ))));
            }
            if action.key() == TALENT_TOGGLE_KEY {
                self.set_talents_open(!self.talent_open);
                return Ok(Some(HudPress::HudStateChanged));
            }
            if action.key() == TALENT_ATTR_KEY {
                return Ok(self.shown.and_then(|displayed| {
                    displayed.command_seat?;
                    Some(HudPress::Command(Input::Play(
                        displayed.stamp,
                        Action::LearnAttributeBonus,
                    )))
                }));
            }
            if let Some(slot_idx) = action.key().checked_sub(LEARN_ABILITY_BASE)
                && let Some(slot) = u8::try_from(slot_idx).ok().and_then(AbilitySlot::new)
            {
                return Ok(self.shown.and_then(|displayed| {
                    displayed.command_seat?;
                    Some(HudPress::Command(Input::Play(
                        displayed.stamp,
                        Action::Learn(slot),
                    )))
                }));
            }
            if let Some(slot_idx) = action.key().checked_sub(TALENT_SLOT_BASE)
                && let Some(slot) = u8::try_from(slot_idx).ok().and_then(TalentSlot::new)
            {
                return Ok(self.shown.and_then(|displayed| {
                    displayed.command_seat?;
                    Some(HudPress::Command(Input::Play(
                        displayed.stamp,
                        Action::LearnTalent(slot),
                    )))
                }));
            }
            if let Some(offset) = action.key().checked_sub(TOP_FOCUS_BASE)
                && let Some(slot) = u8::try_from(offset).ok().and_then(SlotId::new)
            {
                if action.revision() != self.top_revision {
                    return Ok(None);
                }
                return Ok(Some(HudPress::Command(Input::Focus(Some(slot)))));
            }
            let button = match action.key().checked_sub(USE_ITEM_BASE) {
                Some(index) if (index as usize) < self.item_slots.len() => {
                    self.item_slots.get(index as usize)
                }
                _ => self.buttons.get(action.key() as usize),
            };
            let Some(button) = button else {
                return Ok(self.shown.and_then(|displayed| {
                    self.shop.resolve(action, shift).or_else(|| {
                        displayed.command_seat?;
                        self.controls.resolve(action, displayed.stamp)
                    })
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

    /// The cursor over an item of the open shop, for a player who can buy there.
    #[must_use]
    pub fn shop_cursor(&self) -> Option<CursorKind> {
        self.shown?.command_seat?;
        let item = self.hud.shop_item_at_panel(self.hud.ui.hovered()?)?;
        Some(if self.shop.sells(item)? {
            CursorKind::Buy
        } else {
            CursorKind::CannotBuy
        })
    }

    /// Context (right) click on HUD surfaces: buy hovered shop/quick-buy/sticky item,
    /// or issue Move/Attack order onto a minimap world location when authorized.
    pub fn context_click(
        &mut self,
        point: [LayoutUnit; 2],
        shift: bool,
        at: Instant,
    ) -> Option<HudPress> {
        let displayed = self.shown?;
        let seat = displayed.command_seat?;
        if let Some(uv) = self.hud.minimap_uv(point)
            && let Some(world) = self.minimap_uv_to_world(uv)
        {
            // Who runs with the right button held and slips over the edge of the minimap does not
            // mean to walk across the map. The camera and a ping follow at once, as in the game.
            let is_slip = self.minimap_entered.is_some_and(|since| {
                at.nanos().saturating_sub(since.nanos()) < self.minimap_deaf_for.nanos()
            });
            if is_slip {
                return None;
            }
            let cmd = Input::Play(displayed.stamp, Action::Move(world));
            return Some(HudPress::Command(if shift {
                cmd.with_shift()
            } else {
                cmd
            }));
        }
        if let Some(hovered) = self.hud.ui.hovered()
            && let Some(shop_item) = self.hud.shop_item_at_panel(hovered)
            && let Ok(raw) = u16::try_from(shop_item.get().checked_sub(1)?)
        {
            let product = self.hud.shop_product_at_panel(hovered);
            let shelf = product.and_then(|product| product.neutral);
            return self
                .shop
                .buy_hovered(ItemId(raw), shelf, displayed.stamp, seat);
        }
        self.ask_for_item_menu(point)
            .or_else(|| self.ask_for_courier_menu(point))
            .or_else(|| self.toggle_automatic(displayed.stamp))
    }

    /// Have the ability under the cursor cast by itself from now on, or no longer.
    fn toggle_automatic(&self, stamp: Presented) -> Option<HudPress> {
        let mut over = self.hud.ui.hovered();
        while let Some(id) = over {
            if let Some(button) = self.buttons.iter().find(|button| button.panel == id) {
                let binding = button.binding?;
                let CastSlot::Ability(slot) = binding.slot else {
                    return None;
                };
                let toggles = binding.alternate == Some(AlternateAction::ToggleAuto);
                let toggle = Input::Play(stamp, Action::ToggleAuto(slot));
                return toggles.then_some(HudPress::Command(toggle));
            }
            over = self.hud.ui.panel(id).ok()?.parent;
        }
        None
    }
}

/// What the banner over a match that stands still tells.
fn paused(snap: &MatchSnapshot<'_>) -> Option<hud::Paused> {
    let left = snap.pause?.resume_countdown.count();
    let rate = snap.frame.as_ref()?.rate().per_second();
    Some(if left > 0 {
        hud::Paused::Resuming(left.div_ceil(u32::from(rate)))
    } else if snap.authority.seat.is_some() {
        hud::Paused::ForPlayers
    } else {
        hud::Paused::ForSpectators
    })
}

/// The slot an item is used from by its place among the item buttons: two rows, the backpack that
/// nothing is used from, the scroll and the neutral item.
fn item_place(index: usize) -> Option<ItemSlot> {
    const SCROLL: usize = dotaoss_core::rules::INVENTORY_SLOTS + 3;
    match index {
        0..dotaoss_core::rules::INVENTORY_SLOTS => u8::try_from(index).ok().and_then(ItemSlot::new),
        SCROLL => Some(ItemSlot::TOWN_PORTAL),
        index if index == SCROLL + 1 => Some(ItemSlot::NEUTRAL),
        _ => None,
    }
}

/// What the keys of the talent tree learn of it.
fn talent_picks(tree: &hud::TalentTreeView) -> [Option<Action>; 3] {
    let lowest = |side: usize| {
        let tiers = tree.tiers.iter().map(|tier| [&tier.left, &tier.right]);
        let tier = tiers
            .map(|sides| sides[side])
            .position(|choice| choice.action.is_some())?;
        let slot = u8::try_from(2 * tier + side)
            .ok()
            .and_then(TalentSlot::new)?;
        Some(Action::LearnTalent(slot))
    };
    let attributes = tree
        .attribute_bonus_action
        .map(|_| Action::LearnAttributeBonus);
    [lowest(0), lowest(1), attributes]
}

/// The key that casts from `place`, as it is shown on its button.
fn hotkey(keys: Option<&crate::keys::Keys>, place: AbilityKeybind) -> Option<UiText> {
    let chord = keys?.chord_for_cast(place)?;
    PlayerText::new(&chord.display()).ok().map(UiText::Player)
}

pub(super) fn modifier_stem(key: &str) -> &str {
    key.split_once('_')
        .filter(|(prefix, _)| *prefix == "modifier")
        .map_or(key, |(_, rest)| rest)
}

fn micros(ticks: u32, rate: TickRate) -> Result<u32, Error> {
    let micros = (u64::from(ticks) * 1_000_000).div_ceil(u64::from(rate.per_second()));
    micros.try_into().map_err(|_| Error::Limit("cooldown"))
}

/// The way to the next charge, of which `left` ticks remain out of `period`.
fn recharge(left: u32, period: u32, rate: TickRate) -> Result<hud::Cooldown, Error> {
    Ok(hud::Cooldown {
        remaining_micros: micros(left, rate)?,
        duration_micros: micros(period.max(left), rate)?,
    })
}

/// That of an item, reading exact own-side `recharge_left` when disclosed and falling back to
/// the static period when hidden on an enemy unit.
fn item_recharge(value: &ItemView, rate: TickRate) -> Result<Option<hud::Cooldown>, Error> {
    let restore = dotaoss_core::item_def(value.id).and_then(tooltip::item_charge_restore);
    let Some(((max_charges, period), charges)) = restore.zip(value.charges) else {
        return Ok(None);
    };
    let left = if charges < max_charges {
        let own_left = value.recharge_left().count();
        if own_left > 0 { own_left } else { period }
    } else {
        0
    };
    recharge(left, period, rate).map(Some)
}

fn cooldown_view(
    cd: Option<dotaoss_proto::CooldownView>,
    rate: TickRate,
) -> Result<Option<hud::Cooldown>, Error> {
    let Some(cd) = cd else {
        return Ok(None);
    };
    if cd.left.is_zero() {
        return Ok(None);
    }
    let duration_micros = if cd.total.is_zero() {
        0
    } else {
        micros(cd.total.count().max(cd.left.count()), rate)?
    };
    Ok(Some(hud::Cooldown {
        remaining_micros: micros(cd.left.count(), rate)?,
        duration_micros,
    }))
}

/// How long an item cannot be used yet, and whether that is because it has just left the backpack.
fn item_wait(value: &ItemView, rate: TickRate) -> Result<(Option<hud::Cooldown>, bool), Error> {
    let cooldown = cooldown_view(value.cooldown(), rate)?;
    let mute = value.mute_left();
    let left = value
        .cooldown()
        .map_or(dotaoss_proto::Ticks::ZERO, |cooldown| cooldown.left);
    if left >= mute {
        return Ok((cooldown, !mute.is_zero()));
    }
    let whole = dotaoss_core::rules::BACKPACK_MUTE_TICKS;
    recharge(mute.count(), whole, rate).map(|wait| (Some(wait), true))
}

/// An item as its slot shows it, for a unit with so much mana.
fn item_slot(
    value: &ItemView,
    unit_mana: i32,
    rate: TickRate,
    art: ItemArt<'_>,
) -> Result<hud::ItemSlot, Error> {
    let mana_cost = value.mana_cost();
    let (cooldown, muted) = item_wait(value, rate)?;
    Ok(hud::ItemSlot {
        content: hud::ItemId::new(u32::from(value.id.0) + 1),
        icon: art.icon_of(value).cloned(),
        cooldown,
        muted,
        charges: value.charges.map(u16::from),
        other_charges: value.dispenser.map(|wards| {
            u16::from(match wards.sentry_active {
                true => wards.observers,
                false => wards.sentries,
            })
        }),
        recharge: item_recharge(value, rate)?,
        passive: value.aim.is_none(),
        mana_cost: mana_cost
            .try_into()
            .map_err(|_| Error::Limit("item mana cost"))?,
        insufficient_mana: mana_cost > unit_mana,
        learned: true,
        ..Default::default()
    })
}

fn inventory(
    items: &[Option<ItemView>],
    town_portal: Option<&ItemView>,
    neutral: Option<&dotaoss_proto::NeutralEquipmentView>,
    unit_mana: i32,
    rate: TickRate,
    art: ItemArt<'_>,
) -> Result<hud::Inventory, Error> {
    let mut slots = hud::Inventory::default();
    let item = |value: &ItemView| item_slot(value, unit_mana, rate, art);
    for (index, (slot, value)) in slots.items.iter_mut().zip(items).enumerate() {
        if let Some(value) = value {
            *slot = item(value)?;
            slot.inactive = index >= dotaoss_core::rules::INVENTORY_SLOTS;
        }
    }
    if let Some(scroll) = town_portal {
        slots.teleport = item(scroll)?;
    }
    if let Some(neutral) = neutral {
        if let Some(as_item) = dotaoss_core::admission::neutral_as_item(*neutral, SlotId::of::<0>())
        {
            slots.neutral = item(&as_item)?;
            slots.neutral.selected = neutral.active()
                && neutral.artifact.is_some_and(|artifact| {
                    dotaoss_core::item_def(artifact)
                        .is_some_and(|def| def.behavior.has(dotaoss_core::Behavior::TOGGLE))
                });
        } else if let Some(artifact) = neutral.artifact {
            slots.neutral.content = hud::ItemId::new(u32::from(artifact.0) + 1);
            slots.neutral.icon = art.icons.get(&artifact).cloned();
            slots.neutral.learned = true;
            slots.neutral.cooldown = cooldown_view(neutral.cooldown(), rate)?;
        }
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BuybackState {
    pub cost: i32,
    pub surplus: i32,
    pub cooldown_seconds: u16,
    pub ready: bool,
    pub not_enough_gold: bool,
}

pub(crate) fn buyback_state(player: &PlayerView, tick: u32, hz: u32) -> Option<BuybackState> {
    let bb = player.buyback()?;
    let gold = player.gold()?;
    let cost = dotaoss_core::buyback_cost(player.current_net_worth()?);
    let refusal = dotaoss_core::buyback_refusal(true, gold, cost, tick, bb.ready_at.index(), false);
    let cooldown_seconds = bb
        .ready_at
        .index()
        .saturating_sub(tick)
        .div_ceil(hz.max(1))
        .min(u32::from(u16::MAX)) as u16;
    Some(BuybackState {
        cost,
        surplus: gold.saturating_sub(cost),
        cooldown_seconds,
        ready: refusal.is_ok(),
        not_enough_gold: refusal == Err(dotaoss_proto::RejectReason::NotEnoughGold),
    })
}

pub(crate) fn ultimate(
    abilities: &[dotaoss_proto::AbilityView],
) -> Option<&dotaoss_proto::AbilityView> {
    abilities
        .iter()
        .find(|a| dotaoss_core::ability_def(a.id).is_some_and(|d| d.ultimate))
}

fn experience(player: &PlayerView) -> Option<Ratio> {
    let xp = dotaoss_core::rules::XP_THRESHOLDS.get(usize::from(player.level.saturating_sub(1))..);
    match xp {
        Some([base, next, ..]) => Ratio::fraction(
            player.xp().saturating_sub(*base).max(0) as u32,
            (next - base) as u32,
        ),
        // The game leaves the ring closed around the last level.
        Some([_]) => Some(Ratio::ONE),
        _ => None,
    }
}

fn primary(attr: Option<dotaoss_proto::Attribute>, is_hero: bool) -> Option<hud::PrimaryAttribute> {
    attr.map(|a| match a {
        dotaoss_proto::Attribute::Strength => hud::PrimaryAttribute::Strength,
        dotaoss_proto::Attribute::Agility => hud::PrimaryAttribute::Agility,
        dotaoss_proto::Attribute::Intelligence => hud::PrimaryAttribute::Intelligence,
    })
    .or_else(|| is_hero.then_some(hud::PrimaryAttribute::Universal))
}

/// What a unit is worth by itself and what is added to it, as the game writes them side by side.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StatParts {
    pub damage: [i32; 2],
    pub armor: [i32; 2],
    pub movement: [i32; 2],
    pub attributes: [[i32; 2]; 3],
}

/// Takes the stats of a unit apart. The client supplies it from the rules of the simulator.
pub type StatPartsFn = fn(&UnitView) -> StatParts;

fn sheet(unit: &UnitView, parts: StatParts) -> hud::Stats {
    let bonus = |[_, bonus]: [i32; 2]| (bonus != 0).then_some(bonus);
    let [strength, agility, intelligence] = parts.attributes;
    hud::Stats {
        damage: parts.damage[0],
        bonus_damage: bonus(parts.damage),
        armor: parts.armor[0],
        bonus_armor: bonus(parts.armor),
        movement: parts.movement.iter().sum(),
        attack_speed: unit.attack_speed.to_int(),
        strength: strength.iter().sum(),
        agility: agility.iter().sum(),
        intelligence: intelligence.iter().sum(),
        bonus_strength: bonus(strength),
        bonus_agility: bonus(agility),
        bonus_intelligence: bonus(intelligence),
        magic_resistance: dotaoss_core::magic_resist_bp(unit.magic_resist) / 100,
        physical_resistance: (10000
            - dotaoss_core::mitigate(10000, DamageKind::Physical, unit.armor, 0))
            / 100,
        primary: primary(unit.primary, unit.hero.is_some()),
        ..Default::default()
    }
}

/// The whole of each stat, with nothing told apart.
fn whole(unit: &UnitView) -> StatParts {
    let has = &unit.attributes;
    let attributes = [has.strength, has.agility, has.intelligence];
    StatParts {
        damage: [unit.attack_damage, 0],
        armor: [unit.armor.to_int(), 0],
        movement: [unit.move_speed.to_int(), 0],
        attributes: attributes.map(|has| [has.to_int(), 0]),
    }
}

fn unit_barriers(unit: &UnitView) -> hud::Barriers {
    let mut sum = [(0u32, 0u32); 3];
    for b in &unit.barriers {
        if b.remaining == 0 || b.maximum == 0 {
            continue;
        }
        let idx = match b.kind {
            dotaoss_proto::BarrierKind::All => 0,
            dotaoss_proto::BarrierKind::Physical => 1,
            dotaoss_proto::BarrierKind::Magical => 2,
        };
        sum[idx].0 = sum[idx].0.saturating_add(b.remaining.min(b.maximum));
        sum[idx].1 = sum[idx].1.saturating_add(b.maximum);
    }
    let part = |(remaining, maximum)| {
        (remaining > 0 && maximum > 0).then_some(hud::Barrier { remaining, maximum })
    };
    hud::Barriers {
        all: part(sum[0]),
        physical: part(sum[1]),
        magical: part(sum[2]),
    }
}

/// Data-driven finite unit-lifetime modifiers driving `#xp.ShowLifetimeBar`.
const LIFETIME_EFFECTS_TABLE: &str = include_str!("../data/lifetime_effects.tsv");

fn parse_lifetime_effects() -> Vec<dotaoss_proto::EffectId> {
    LIFETIME_EFFECTS_TABLE
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(dotaoss_proto::EffectId::from_key)
        .collect()
}

/// Finite remaining lifetime of a summon or illusion from `lifetime_effects.tsv`.
fn unit_lifetime(
    unit: &UnitView,
    hz: u32,
    effects: &[dotaoss_proto::EffectId],
) -> Option<hud::Lifetime> {
    let finite = |e: &dotaoss_proto::EffectView| -> Option<(u32, u32)> {
        let t = e.time?;
        let rem = t.left.count();
        let total = t.total.count();
        (rem > 0 && total > 0).then_some((rem, total))
    };
    let (rem, total) = effects.iter().find_map(|&id| {
        unit.effects
            .iter()
            .find_map(|e| (e.id == id).then(|| finite(e))?)
    })?;
    let remaining_seconds = rem.div_ceil(hz.max(1)).min(u32::from(u16::MAX)) as u16;
    let progress = Ratio::fraction(rem.min(total), total)?;
    Some(hud::Lifetime {
        remaining_seconds,
        progress,
    })
}

fn stats(
    unit: &UnitView,
    player: &PlayerView,
    stats: hud::Stats,
    lifetime: Option<hud::Lifetime>,
) -> hud::HeroStats {
    hud::HeroStats {
        hero: crate::selection::hero_key(player.hero),
        health: Some(resource(unit.hp, unit.max_hp, unit.hp_regen)),
        mana: Some(resource(unit.mana, unit.max_mana, unit.mana_regen)),
        barriers: unit_barriers(unit),
        level: u16::from(unit.level),
        experience: experience(player),
        lifetime,
        dead: unit.hp <= 0,
        stats,
    }
}

/// `level` is what its script says, for a unit that has none in the match, as a tower.
fn unit_stats(
    unit: &UnitView,
    stats: hud::Stats,
    level: Option<i16>,
    lifetime: Option<hud::Lifetime>,
) -> hud::HeroStats {
    let script = level.and_then(|level| u16::try_from(level).ok());
    let own = Some(u16::from(unit.level)).filter(|&level| level > 0);
    let hero = unit
        .hero
        .map(crate::selection::hero_key)
        .unwrap_or_else(|| crate::selection::hero_key(dotaoss_proto::HeroId(0)));
    hud::HeroStats {
        hero,
        health: (unit.max_hp > 0).then(|| resource(unit.hp, unit.max_hp, unit.hp_regen)),
        mana: (unit.max_mana > 0).then(|| resource(unit.mana, unit.max_mana, unit.mana_regen)),
        barriers: unit_barriers(unit),
        level: own.or(script).unwrap_or_default(),
        experience: None,
        lifetime,
        dead: unit.hp <= 0,
        stats,
    }
}

fn dead_stats(player: &PlayerView) -> hud::HeroStats {
    let kit = player.kit();
    let (health, mana) = match kit {
        Some(k) => (
            (k.max_hp > 0).then_some(hud::Resource {
                current: 0,
                maximum: k.max_hp as u32,
                regen_tenths: 0,
            }),
            (k.max_mana > 0).then_some(hud::Resource {
                current: player.kit_mana().unwrap_or(0).max(0) as u32,
                maximum: k.max_mana as u32,
                regen_tenths: 0,
            }),
        ),
        None => (None, None),
    };
    hud::HeroStats {
        hero: crate::selection::hero_key(player.hero),
        health,
        mana,
        barriers: hud::Barriers::default(),
        level: u16::from(player.level),
        experience: kit.and_then(|_| experience(player)),
        lifetime: None,
        dead: true,
        stats: hud::Stats {
            primary: dotaoss_core::hero_def(player.hero)
                .and_then(|def| primary(def.unit.primary, true)),
            ..Default::default()
        },
    }
}

fn ult_status(abilities: &[dotaoss_proto::AbilityView], mana: Option<i32>) -> hud::UltStatus {
    let Some(ult) = ultimate(abilities) else {
        return hud::UltStatus::Unlearned;
    };
    if ult.level.unwrap_or(0) == 0 {
        return hud::UltStatus::Unlearned;
    }
    if !ult.cooldown_left().is_zero() {
        return hud::UltStatus::OnCooldown;
    }
    if let Some(m) = mana
        && ult.mana_cost().unwrap_or(0) > m
    {
        return hud::UltStatus::ReadyNoMana;
    }
    hud::UltStatus::Ready
}

pub(crate) fn scoreboard(frame: &WorldFrame<'_>) -> Result<hud::TopBar, Error> {
    let seconds = frame.game_time().micros().div_euclid(1_000_000);
    let tick = frame.header().tick;
    let hz = u32::from(frame.rate().per_second()).max(1);
    let viewer = match frame.perspective() {
        Perspective::Team(team) => Some(team),
        Perspective::Spectator => None,
    };
    let mut top = hud::TopBar {
        game_seconds: Some(seconds as i32),
        night: frame.night(),
        ..Default::default()
    };
    let radiant_enemy = viewer.is_some_and(|vt| vt != Team::Radiant);
    let dire_enemy = viewer.is_some_and(|vt| vt != Team::Dire);
    for slot in &mut top.radiant {
        slot.enemy = radiant_enemy;
    }
    for slot in &mut top.dire {
        slot.enemy = dire_enemy;
    }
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
        let Some(slot) = slot else {
            continue;
        };
        let enemy = viewer.is_some_and(|vt| vt != player.team);
        slot.hero = Some(crate::selection::hero_key(player.hero));
        slot.enemy = enemy;
        slot.disconnected = !player.connected;
        if !player.respawn_left.is_zero() {
            let seconds = player.respawn_left.count().div_ceil(hz);
            slot.respawn_seconds = Some(seconds.try_into().map_err(|_| Error::Limit("respawn"))?);
        }
        if !enemy {
            if let Some(hero) = frame.hero(player.slot) {
                let u = hero.observation();
                slot.health = Ratio::fraction(u.hp.max(0) as u32, u.max_hp.max(0) as u32);
                slot.mana = Ratio::fraction(u.mana.max(0) as u32, u.max_mana.max(0) as u32);
                slot.ult = ult_status(&u.abilities, Some(u.mana));
            } else if let Some(kit) = player.kit() {
                slot.ult = ult_status(&kit.abilities, None);
            }
            slot.buyback_ready = buyback_state(player, tick, hz).is_some_and(|bb| bb.ready);
        }
    }
    Ok(top)
}

fn score_rows(
    board: &mut hud::Scoreboard,
    ui: &Ui,
    names: &mut BTreeMap<u16, LocKey>,
    item_icons: &BTreeMap<ItemId, Image>,
    frame: &WorldFrame<'_>,
    lobby: LobbyView<'_>,
    local: Option<&PlayerView>,
) -> Result<(), Error> {
    let viewer = match frame.perspective() {
        Perspective::Team(team) => Some(team),
        Perspective::Spectator => None,
    };
    let tick = frame.header().tick;
    let hz = u32::from(frame.rate().per_second());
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
            let disclosed = viewer.is_none() || viewer == Some(player.team);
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
            row.enemy = viewer.is_some_and(|v| player.team != v);
            row.level = Some(u16::from(player.level));
            row.kills = player.kills;
            row.deaths = player.deaths;
            row.assists = player.assists;
            row.gold = if disclosed {
                player.gold().map(|v| v.max(0) as u32)
            } else {
                None
            };
            row.net_worth = if disclosed {
                player.current_net_worth().map(|v| v.max(0) as u32)
            } else {
                None
            };
            row.respawn_seconds = (!player.respawn_left.is_zero()).then(|| {
                player
                    .respawn_left
                    .count()
                    .div_ceil(hz)
                    .min(u32::from(u16::MAX)) as u16
            });
            // Ultimate status & buyback readiness are strictly FoW-private (own team or Spectator only).
            row.ultimate_seconds = if disclosed {
                frame
                    .hero(player.slot)
                    .map(|h| h.observation().abilities.as_slice())
                    .or_else(|| player.kit().map(|k| k.abilities.as_slice()))
                    .and_then(ultimate)
                    .filter(|ult| ult.level.unwrap_or(0) > 0)
                    .map(|ult| {
                        ult.cooldown_left()
                            .count()
                            .div_ceil(hz)
                            .min(u32::from(u16::MAX)) as u16
                    })
            } else {
                None
            };
            row.buyback = if disclosed {
                buyback_state(player, tick, hz).map(|bb| bb.ready)
            } else {
                None
            };
            row.items = Default::default();
            if let Some(hero) = frame.hero(player.slot) {
                for (dst, src) in row.items.iter_mut().zip(&hero.observation().items) {
                    *dst = src.as_ref().and_then(|it| item_icons.get(&it.id).cloned());
                }
            } else if disclosed && let Some(kit) = player.kit() {
                for (dst, src) in row.items.iter_mut().zip(&kit.items) {
                    *dst = src.as_ref().and_then(|it| item_icons.get(&it.id).cloned());
                }
            }
        }
    }
    Ok(())
}

/// Build a stock `DOTAChannelBar` payload from `(remaining_ms, total_ms)`.
/// Matches build 7029 `CDOTA_Hud_ChannelBar::Update` (`ceil(seconds * 10)`).
fn make_channel_bar(
    icon: Option<Image>,
    remaining_ms: u64,
    total_ms: u64,
) -> Option<hud::ChannelBar> {
    let total = u32::try_from(total_ms).ok().filter(|&ms| ms > 0)?;
    let clamped = remaining_ms.min(total_ms);
    let progress = Ratio::fraction(clamped as u32, total).unwrap_or(Ratio::ZERO);
    let remaining_tenths = clamped.div_ceil(100).min(u64::from(u16::MAX)) as u16;
    Some(hud::ChannelBar {
        icon,
        progress,
        remaining_tenths,
    })
}

fn teleport_item_id(actor: &UnitView) -> Option<ItemId> {
    actor
        .town_portal
        .as_ref()
        .map(|tp_slot| tp_slot.id)
        .or_else(|| {
            dotaoss_core::ITEMS
                .iter()
                .find(|def| matches!(def.effect, dotaoss_core::UseSpec::Teleport(_)))
                .map(|def| def.id)
        })
}

fn active_item_id(actor: &UnitView, slot: ItemSlot) -> Option<ItemId> {
    if slot == ItemSlot::TOWN_PORTAL {
        actor.town_portal.as_ref().map(|i| i.id)
    } else if slot == ItemSlot::NEUTRAL {
        actor.neutral.and_then(|n| n.artifact)
    } else {
        actor
            .items
            .get(usize::from(slot.index()))
            .and_then(|held| held.as_ref().map(|i| i.id))
    }
}

fn varies_by_rank<T: PartialEq>(levels: &[T]) -> bool {
    levels.len() > 1 && levels.iter().any(|v| *v != levels[0])
}

/// Resolve total channel duration in milliseconds for `actor` channeling `ability` using
/// `Growth` (Scepter/Shard/talents and Eldwurm's Edda rank-5 half-step) and `def.duration`.
/// Returns `None` when `AbilityView.level` is redacted on an enemy unit and the channel duration
/// varies by rank (hiding the bar instead of guessing rank 1).
fn ability_channel_total_ms(
    frame: &WorldFrame<'_>,
    actor: &UnitView,
    ability: AbilityId,
    hz: u32,
) -> Option<u64> {
    let def = dotaoss_core::ability_def(ability)?;
    let known_level = actor
        .abilities
        .iter()
        .find(|a| a.id == ability)
        .and_then(|a| a.level);
    let mut growth = frame.growth(actor.id);
    growth.has_scepter |= actor.upgrades.scepter
        || actor
            .items
            .iter()
            .flatten()
            .any(|it| it.id == dotaoss_core::SCEPTER_ITEM);
    let of = dotaoss_proto::Inflictor::Ability(ability);

    if let Some(data) = dotaoss_core::ability_data(def.key) {
        if let Some(val) = ["AbilityChannelTime", "channel_time", "channel_duration"]
            .into_iter()
            .find_map(|k| data.find(k))
        {
            if known_level.is_none() && varies_by_rank(val.levels) {
                return None;
            }
            let mut dec = growth.eval_value(val, known_level);
            // Abilities that only channel when Scepter is held (e.g. `AbilityChannelTime` = `[0;
            // scepter set 6]`) can only appear in `UnitView.channel` while Scepter is active even
            // if `PlayerView.scepter_active` is redacted on the opposing side.
            if dec.0 <= 0
                && !growth.has_scepter
                && val
                    .bonuses
                    .iter()
                    .any(|&(k, _)| k.starts_with(dotaoss_core::SCEPTER_BONUS))
            {
                let mut with_scepter = growth;
                with_scepter.has_scepter = true;
                dec = with_scepter.eval_value(val, known_level);
            }
            if dec.0 > 0 {
                return Some(u64::from(dec.secs().0));
            }
        }
        if !data.channel.is_empty() {
            if known_level.is_none() && varies_by_rank(data.channel) {
                return None;
            }
            let base = growth
                .value(of, "AbilityChannelTime", known_level)
                .map_or(0, |dec| dec.0.max(0) as u64);
            let bonus = growth
                .value(of, "scepter_bonus_duration", known_level)
                .map_or(0, |dec| dec.0.max(0) as u64);
            let ms = base.saturating_add(bonus);
            if ms > 0 {
                return Some(ms);
            }
        }
    }
    (def.duration > 0).then(|| u64::from(def.duration) * 1000 / u64::from(hz))
}

fn resolve_channel_bar(
    frame: &WorldFrame<'_>,
    actor: &UnitView,
    hz: u32,
    ability_icons: &BTreeMap<AbilityId, Image>,
    item_icons: &BTreeMap<ItemId, Image>,
) -> Option<hud::ChannelBar> {
    if actor.hp <= 0 || hz == 0 {
        return None;
    }
    // 1. Active teleports (`WorldView.teleports` — covers Town Portal Scroll, Boots of Travel,
    //    and Tinker Keen Teleport with server-authoritative `ticks_total` and `ticks_left`,
    //    including Outpost 4s vs Tower 3s and talent bonuses). Require a channeling `action` so
    //    an idle enemy illusion sharing the seat never displays a channel bar.
    let channel = actor
        .action
        .filter(|a| a.phase == dotaoss_proto::ActionPhase::Channel);
    if let Some(action) = channel
        && let Some(player) = frame.seat_of(actor)
        && let Some(tp) = frame.shop_view().teleports.iter().find(|tp| {
            tp.slot == player.slot && tp.ticks_total.count() > 0 && tp.ticks_left.count() > 0
        })
    {
        let total_ms = u64::from(tp.ticks_total.count()) * 1000 / u64::from(hz);
        let remaining_ms = u64::from(tp.ticks_left.count()) * 1000 / u64::from(hz);
        let icon = match action.inflictor {
            Some(dotaoss_proto::Inflictor::Ability(id)) => ability_icons.get(&id).cloned(),
            Some(dotaoss_proto::Inflictor::Item(id)) => item_icons.get(&id).cloned(),
            _ => None,
        }
        .or_else(|| teleport_item_id(actor).and_then(|id| item_icons.get(&id).cloned()));
        return make_channel_bar(icon, remaining_ms, total_ms);
    }
    // 2. Channeled hero abilities, map objective channels (`ability_capture`,
    //    `ability_lamp_use`, `twin_gate_portal_warp`), and channeled active items
    //    (e.g. Meteor Hammer, Forager's Kit).
    if let Some(action) = channel {
        let now = dotaoss_proto::Tick::new(frame.header().tick);
        let elapsed_ticks = action.phase_zero.until(now) / dotaoss_proto::Beat::PER_TICK;
        let elapsed_ms = elapsed_ticks * 1000 / u64::from(hz);
        match action.inflictor {
            Some(dotaoss_proto::Inflictor::Ability(ability)) => {
                let total_ms = ability_channel_total_ms(frame, actor, ability, hz)?;
                // Hide instead of sitting stuck at 0.0s if an undisclosed modifier/resistance
                // extended the channel beyond the resolved duration.
                if elapsed_ms > total_ms {
                    return None;
                }
                return make_channel_bar(
                    ability_icons.get(&ability).cloned(),
                    total_ms - elapsed_ms,
                    total_ms,
                );
            }
            Some(dotaoss_proto::Inflictor::Item(item_id)) => {
                let total_ms = u64::from(
                    dotaoss_core::item_channel_time(item_id)
                        .map(|ms| ms.0)
                        .filter(|&ms| ms > 0)?,
                );
                return make_channel_bar(
                    item_icons.get(&item_id).cloned(),
                    total_ms.saturating_sub(elapsed_ms),
                    total_ms,
                );
            }
            _ => {}
        }
        if let Some(item_slot) = actor.active_item()
            && let Some(item_id) = active_item_id(actor, item_slot)
        {
            let total_ms = u64::from(
                dotaoss_core::item_channel_time(item_id)
                    .map(|ms| ms.0)
                    .filter(|&ms| ms > 0)?,
            );
            return make_channel_bar(
                item_icons.get(&item_id).cloned(),
                total_ms.saturating_sub(elapsed_ms),
                total_ms,
            );
        }
    }
    None
}

#[cfg(test)]
mod channel_bar_tests {
    use super::*;
    use crate::api::{Clock, Manual, Perspectives, Start, Timeline, World};
    use alloc::vec;
    use dotaoss_proto::{
        ActionPhase, ActivityView, Angle, Attributes, Beat, GameSpan, RulePreset, StatusFlags,
        TeleportView, Ticks, UnitActionView, UnitKind, UnitUpgrades, WorldView,
    };

    fn test_hero(
        idx: u32,
        team: Team,
        hero: HeroId,
        owner: SlotId,
        action: Option<UnitActionView>,
    ) -> UnitView {
        UnitView {
            id: EntityId::new(idx, 1),
            kind: UnitKind::Hero,
            team,
            pos: Vec2::ZERO,
            facing: Angle::default(),
            hp: 700,
            max_hp: 1000,
            mana: 250,
            max_mana: 400,
            move_speed: Fixed::ZERO,
            attack_damage: 60,
            attack_range: Fixed::ZERO,
            attack_time: GameSpan::ZERO,
            attack_point: GameSpan::ZERO,
            attack_speed: Fixed::from_int(100),
            armor: Fixed::ZERO,
            magic_resist: Fixed::ZERO,
            collision: Fixed::ZERO,
            bound: Fixed::ZERO,
            statuses: StatusFlags::default(),
            attributes: Attributes::ZERO,
            primary: None,
            hero: Some(hero),
            owner: Some(owner),
            level: 6,
            abilities: vec![],
            items: vec![],
            effects: vec![],
            attack_damage_min: 55,
            attack_damage_max: 65,
            hp_regen: Fixed::ZERO,
            mana_regen: Fixed::ZERO,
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
            action,
            neutral: None,
            is_illusion: false,
            barriers: vec![],
            activity: ActivityView::default(),
            summoned_by: None,
            host: None,
            template: None,
            objective_ready: None,
            look: 0,
            upgrades: UnitUpgrades::default(),
            own: None,
        }
    }

    #[test]
    fn make_channel_bar_rounds_remaining_tenths_with_ceil() {
        for (remaining_ms, total_ms, expected_tenths) in [
            (2400, 3000, 24),
            (2301, 3000, 24),
            (2300, 3000, 23),
            (33, 3000, 1),
            (1, 3000, 1),
            (0, 3000, 0),
        ] {
            let bar = make_channel_bar(None, remaining_ms, total_ms).expect("valid channel bar");
            assert_eq!(
                bar.remaining_tenths, expected_tenths,
                "remaining_ms={remaining_ms} should ceil to {expected_tenths} tenths"
            );
        }
        assert!(make_channel_bar(None, 100, 0).is_none());
    }

    #[test]
    fn enemy_teleport_channel_bar_uses_server_duration_and_skips_idle_illusion() {
        let hz = 30u32;
        let rate = TickRate::new(hz as u16).unwrap();
        let at = Clock::new(Manual::default()).now().unwrap();
        let own = SlotId::of::<0>();
        let foe = SlotId::of::<1>();
        let now_tick = Tick::new(200);
        let began_tick = Tick::new(200 - hz);
        let tp_action = UnitActionView {
            began: began_tick,
            phase: ActionPhase::Channel,
            phase_zero: Beat::at(began_tick),
            inflictor: Some(Inflictor::Item(ItemId::TOWN_PORTAL_SCROLL)),
        };

        let own_hero = test_hero(10, Team::Radiant, HeroId::AXE, own, None);
        let enemy_channeler = test_hero(20, Team::Dire, HeroId::GRIMSTROKE, foe, Some(tp_action));
        let enemy_idle_illusion = test_hero(21, Team::Dire, HeroId::GRIMSTROKE, foe, None);

        let view = WorldView {
            tick: now_tick,
            viewer: Some(Team::Radiant),
            players: vec![
                PlayerView {
                    slot: own,
                    team: Team::Radiant,
                    hero: HeroId::AXE,
                    unit: Some(own_hero.id),
                    level: 6,
                    kills: 0,
                    deaths: 0,
                    assists: 0,
                    respawn_left: Ticks::ZERO,
                    seen_at: None,
                    bought_back_at: None,
                    abandoned: false,
                    connected: true,
                    own: None,
                },
                PlayerView {
                    slot: foe,
                    team: Team::Dire,
                    hero: HeroId::GRIMSTROKE,
                    unit: None,
                    level: 6,
                    kills: 0,
                    deaths: 0,
                    assists: 0,
                    respawn_left: Ticks::ZERO,
                    seen_at: None,
                    bought_back_at: None,
                    abandoned: false,
                    connected: true,
                    own: None,
                },
            ],
            units: vec![
                own_hero,
                enemy_channeler.clone(),
                enemy_idle_illusion.clone(),
            ],
            // 4.0s Outpost teleport with 3.0s remaining (differs from fixed 3.0s TP item time).
            teleports: vec![TeleportView {
                slot: foe,
                team: Team::Dire,
                building: EntityId::new(99, 1),
                destination: Vec2::ZERO,
                ticks_left: Ticks::new(3 * hz),
                ticks_total: Ticks::new(4 * hz),
            }],
            ..WorldView::default()
        };

        let mut world = World::start(
            &Start {
                match_id: 7,
                map: dotaoss_core::DOTA_ID,
                preset: RulePreset::Default,
                objectives: dotaoss_proto::ObjectiveSet::ALL,
                rate,
                perspective: Perspective::Team(Team::Radiant),
                pregame: 0,
                timeline: Timeline::Arrival,
            },
            at,
        );
        world
            .ingest(at, Arc::new(view), &[], None, Perspectives::RADIANT, |_| {})
            .unwrap();
        let frame = world.sample(at).unwrap();
        let empty_abilities = BTreeMap::new();
        let empty_items = BTreeMap::new();

        // Channeling enemy hero with withheld PlayerView.unit gets the 4.0s server TP bar
        // (3.0s remaining -> progress 3/4, 30 tenths), not the fixed 3.0s fallback (2.0s / 2/3).
        let bar = resolve_channel_bar(&frame, &enemy_channeler, hz, &empty_abilities, &empty_items)
            .expect("channeling enemy teleport must render a channel bar");
        assert_eq!(bar.remaining_tenths, 30);
        assert_eq!(bar.progress, Ratio::fraction(3000, 4000).unwrap());

        // Idle camouflaged enemy illusion belonging to the teleporting seat shows no channel bar.
        assert_eq!(
            resolve_channel_bar(
                &frame,
                &enemy_idle_illusion,
                hz,
                &empty_abilities,
                &empty_items,
            ),
            None
        );
    }
}
