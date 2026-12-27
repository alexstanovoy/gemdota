//! Lobby-authorized hero selection (All Pick and Captains Mode).
//! Inspection and hero search are local until a stock Lock-In / Captain / Ban / Pick
//! button fires. Final admission checks the current roster once more in ClientApp.
use crate::{
    api::{DraftAction, Input, Instant, LobbyView},
    ui::ChatLine,
};
use alloc::{
    collections::{BTreeMap, VecDeque},
    string::String,
    vec::Vec,
};
use dotaoss_proto::{
    Attribute, Audience, CaptainsModePhase, Fixed, HeroId, PickPhase, Team, TickRate,
};
use gemdota2_ui::{
    Error, Image, LocKey, Locale, PanelId, PlayerText, Pointer, PointerEvent, Stock, Ui, UiTime,
    Work, hud, menu,
};

/// Stock hero metadata parsed from `scripts/npc/heroes/{key}.txt` + English locale.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeroMeta {
    pub complexity: u8,
    pub roles: [u8; menu::HeroRole::COUNT],
    pub description: Option<LocKey>,
    pub abilities: Vec<Image>,
    pub similar: [Option<Image>; 3],
}

pub enum SelectionAction {
    Inspect(HeroId),
    Submit(Input),
    Settings,
    Dashboard,
}

pub struct SelectionScreen {
    screen: menu::HeroPick,
    roster: Vec<HeroId>,
    hero_names: BTreeMap<HeroId, LocKey>,
    hero_portraits: BTreeMap<HeroId, Image>,
    status: Vec<menu::Availability>,
    slots: Vec<menu::PickSlot>,
    local_cm_picks: Vec<(hud::HeroId, LocKey, bool)>,
    inspected: Option<HeroId>,
    search_query: String,
    chat_draft: String,
    chat_messages: Vec<hud::Message>,
    locked: bool,
    last_stage: menu::DraftStage,
    dirty: bool,
    revision: u64,
}

pub(crate) fn hero_key(id: HeroId) -> hud::HeroId {
    hud::HeroId::new(u32::from(id.0) + 1).expect("nonzero registry handle")
}

impl SelectionScreen {
    pub fn mount(
        stock: Stock<'_>,
        locale: &Locale,
        roster: &[HeroId],
        portrait: impl FnMut(HeroId) -> Option<Image>,
    ) -> Result<Self, Error> {
        Self::mount_with_meta(stock, locale, roster, portrait, |_| HeroMeta::default())
    }

    pub fn mount_with_meta(
        stock: Stock<'_>,
        locale: &Locale,
        roster: &[HeroId],
        mut portrait: impl FnMut(HeroId) -> Option<Image>,
        mut meta: impl FnMut(HeroId) -> HeroMeta,
    ) -> Result<Self, Error> {
        if roster.len() > dotaoss_core::HERO_COUNT {
            return Err(Error::Limit("hero pool"));
        }
        let mut cards = Vec::with_capacity(roster.len());
        let mut hero_names = BTreeMap::new();
        let mut hero_portraits = BTreeMap::new();
        let mut descriptions = Vec::new();
        let mut abilities = Vec::new();
        let mut similars = Vec::new();
        for &hero in roster {
            let definition =
                dotaoss_core::hero_def(hero).ok_or(Error::InvalidBinding("unknown hero"))?;
            let attribute = match definition.unit.primary {
                Some(Attribute::Agility) => menu::Attribute::Agility,
                Some(Attribute::Intelligence) => menu::Attribute::Intelligence,
                Some(Attribute::Strength) => menu::Attribute::Strength,
                None => menu::Attribute::Universal,
            };
            let name = locale.token(definition.key)?;
            let img = portrait(hero);
            let hero_meta = meta(hero);
            hero_names.insert(hero, name.clone());
            if let Some(p) = img.clone() {
                hero_portraits.insert(hero, p);
            }
            if let Some(desc) = hero_meta.description {
                descriptions.push((hero_key(hero), desc));
            }
            if !hero_meta.abilities.is_empty() {
                abilities.push((hero_key(hero), hero_meta.abilities));
            }
            if hero_meta.similar.iter().any(Option::is_some) {
                similars.push((hero_key(hero), hero_meta.similar));
            }
            cards.push(menu::Hero {
                id: hero_key(hero),
                attribute,
                name,
                portrait: img,
                stats: compute_inspect_stats(
                    hero,
                    definition,
                    hero_meta.complexity,
                    hero_meta.roles,
                ),
            });
        }
        let mut screen = menu::HeroPick::mount(stock, &cards)?;
        for (key, desc) in descriptions {
            screen.set_hero_description(key, desc);
        }
        for (key, icons) in abilities {
            screen.set_hero_abilities(key, icons);
        }
        for (key, icons) in similars {
            screen.set_similar_hero_icons(key, icons);
        }
        Ok(Self {
            screen,
            roster: roster.to_vec(),
            hero_names,
            hero_portraits,
            status: alloc::vec![menu::Availability::Unavailable; roster.len()],
            slots: alloc::vec![menu::PickSlot::default(); 10],
            local_cm_picks: Vec::new(),
            inspected: None,
            search_query: String::new(),
            chat_draft: String::new(),
            chat_messages: Vec::new(),
            locked: false,
            last_stage: menu::DraftStage::AllPick,
            dirty: true,
            revision: 0,
        })
    }

    pub fn card(&self, id: HeroId) -> Option<PanelId> {
        self.screen.card(hero_key(id))
    }

    pub fn ui(&self) -> &Ui {
        &self.screen.ui
    }

    pub fn ui_mut(&mut self) -> &mut Ui {
        &mut self.screen.ui
    }

    pub fn resize(&mut self, viewport: gemdota2_ui::Viewport) {
        self.screen.ui.resize(viewport);
    }

    pub fn inspected(&self) -> Option<HeroId> {
        self.inspected
    }

    pub fn set_inspected(&mut self, hero: Option<HeroId>) {
        if self.inspected != hero {
            self.inspected = hero;
            self.dirty = true;
        }
    }

    pub fn search_query(&self) -> &str {
        &self.search_query
    }

    pub fn push_search_char(&mut self, ch: char) {
        if self.search_query.len() < 32 && (ch.is_ascii_alphanumeric() || ch == ' ' || ch == '-') {
            self.search_query.push(ch);
            self.dirty = true;
        }
    }

    pub fn backspace_search(&mut self) {
        if self.search_query.pop().is_some() {
            self.dirty = true;
        }
    }

    pub fn clear_search(&mut self) {
        if !self.search_query.is_empty() {
            self.search_query.clear();
            self.dirty = true;
        }
    }

    pub fn chat_focused(&self) -> bool {
        self.screen.chat_focused()
    }

    pub fn focus_chat(&mut self, focused: bool) {
        self.screen.focus_chat(focused);
    }

    pub fn push_chat_char(&mut self, ch: char) {
        if self.chat_draft.len() < 160 && !ch.is_control() {
            self.chat_draft.push(ch);
        }
    }

    pub fn backspace_chat(&mut self) {
        self.chat_draft.pop();
    }

    pub fn clear_chat_draft(&mut self) {
        self.chat_draft.clear();
    }

    pub fn submit_chat(&mut self) -> Option<Input> {
        let text = self.chat_draft.trim();
        let cmd = (!text.is_empty()).then(|| Input::Chat {
            audience: Audience::Team,
            text: String::from(text),
        });
        self.chat_draft.clear();
        self.screen.focus_chat(false);
        cmd
    }

    pub fn bind_chat(&mut self, chat: &VecDeque<ChatLine>) -> Result<(), Error> {
        self.chat_messages.clear();
        for line in chat {
            if let Some(msg) = line.message() {
                self.chat_messages.push(msg.clone());
            }
        }
        let draft = (!self.chat_draft.is_empty()).then_some(self.chat_draft.as_str());
        self.screen.bind_chat(&self.chat_messages, draft)
    }

    pub fn bind(&mut self, at: Instant, lobby: LobbyView<'_>) -> Result<Work, Error> {
        let local_team = lobby.local_team();
        let (left, selecting, stage, captains_timers) = match lobby.pick {
            PickPhase::Selecting { left } | PickPhase::Late { left } => {
                (left.millis(), true, menu::DraftStage::AllPick, None)
            }
            PickPhase::Tactical { left } => (left.millis(), false, menu::DraftStage::AllPick, None),
            PickPhase::CaptainsMode(cm) => {
                let team_captain = match local_team {
                    Some(Team::Radiant) => cm.radiant_captain,
                    Some(Team::Dire) => cm.dire_captain,
                    _ => None,
                };
                let local_is_captain = lobby.slot.is_some() && team_captain == lobby.slot;
                let stage = match cm.phase {
                    CaptainsModePhase::Intro => menu::DraftStage::CaptainsIntro,
                    CaptainsModePhase::CaptainPick => menu::DraftStage::CaptainsCaptainPick {
                        team_needs_captain: local_team.is_some() && team_captain.is_none(),
                    },
                    CaptainsModePhase::Ban { team, .. } => menu::DraftStage::CaptainsBan {
                        local_is_captain,
                        local_team_active: local_team == Some(team),
                    },
                    CaptainsModePhase::Pick { team, .. } => menu::DraftStage::CaptainsPick {
                        local_is_captain,
                        local_team_active: local_team == Some(team),
                    },
                    CaptainsModePhase::HeroAssign => menu::DraftStage::CaptainsHeroAssign,
                };
                let active_select = matches!(
                    cm.phase,
                    CaptainsModePhase::Ban { .. }
                        | CaptainsModePhase::Pick { .. }
                        | CaptainsModePhase::HeroAssign
                );
                (
                    cm.phase_left.millis(),
                    active_select,
                    stage,
                    Some((
                        cm.radiant_reserve.millis().div_ceil(1000),
                        cm.dire_reserve.millis().div_ceil(1000),
                    )),
                )
            }
            PickPhase::AbilityDraft(ad) => {
                (ad.left.millis(), false, menu::DraftStage::AllPick, None)
            }
            PickPhase::Waiting => (0, false, menu::DraftStage::AllPick, None),
        };
        let locked = match lobby.pick {
            PickPhase::CaptainsMode(cm) => match cm.phase {
                CaptainsModePhase::HeroAssign => lobby.locked(),
                _ => false,
            },
            _ => !selecting || lobby.locked(),
        };
        self.dirty |= locked != self.locked || stage != self.last_stage;
        self.locked = locked;
        self.last_stage = stage;

        for (&id, slot) in self.roster.iter().zip(&mut self.status) {
            let state = if !lobby.heroes.contains(&id) {
                menu::Availability::Unavailable
            } else if let PickPhase::CaptainsMode(cm) = lobby.pick {
                if cm.bans.contains(&id) {
                    menu::Availability::Banned
                } else if lobby.available(id) {
                    menu::Availability::Available
                } else if cm.radiant_picks.contains(&id) || cm.dire_picks.contains(&id) {
                    menu::Availability::Picked
                } else {
                    menu::Availability::Unavailable
                }
            } else if lobby.available(id) {
                menu::Availability::Available
            } else {
                menu::Availability::Picked
            };
            self.dirty |= state != *slot;
            *slot = state;
        }

        // Rebuild 10 team header slots (0..5 Radiant, 5..10 Dire).
        let mut next_slots = alloc::vec![menu::PickSlot::default(); 10];
        let mut rad_idx = 0usize;
        let mut dire_idx = 5usize;
        for seat in lobby.seats {
            let idx = match seat.team {
                Team::Radiant if rad_idx < 5 => {
                    let i = rad_idx;
                    rad_idx += 1;
                    i
                }
                Team::Dire if dire_idx < 10 => {
                    let i = dire_idx;
                    dire_idx += 1;
                    i
                }
                _ => continue,
            };
            let is_captain = match lobby.pick {
                PickPhase::CaptainsMode(cm) => {
                    cm.radiant_captain == Some(seat.slot) || cm.dire_captain == Some(seat.slot)
                }
                _ => false,
            };
            let hero = seat.hero.and_then(|hid| {
                let name = self.hero_names.get(&hid)?.clone();
                let img = self.hero_portraits.get(&hid).cloned();
                Some((name, img))
            });
            next_slots[idx] = menu::PickSlot {
                player: if seat.role.is_some() && !seat.name.is_empty() {
                    PlayerText::new(&seat.name).ok()
                } else {
                    None
                },
                hero,
                local: lobby.slot == Some(seat.slot),
                captain: is_captain,
            };
        }
        if next_slots != self.slots {
            self.slots = next_slots;
            self.dirty = true;
        }

        // Rebuild local team drafted pool for Captains Mode HeroAssign.
        let mut next_cm_picks = Vec::new();
        if let PickPhase::CaptainsMode(cm) = lobby.pick {
            let pool = match local_team {
                Some(Team::Radiant) => cm.radiant_picks.as_slice(),
                Some(Team::Dire) => cm.dire_picks.as_slice(),
                _ => &[],
            };
            for &hid in pool {
                if let Some(name) = self.hero_names.get(&hid) {
                    next_cm_picks.push((hero_key(hid), name.clone(), lobby.available(hid)));
                }
            }
        }
        if next_cm_picks != self.local_cm_picks {
            self.local_cm_picks = next_cm_picks;
            self.dirty = true;
        }

        if self.dirty {
            self.revision = self
                .revision
                .checked_add(1)
                .ok_or(Error::Limit("pick revisions"))?;
            self.dirty = false;
        }
        let captains = captains_timers.map(|(rad, dire)| menu::CaptainsDraftView {
            stage,
            radiant_reserve_seconds: rad,
            dire_reserve_seconds: dire,
            local_team_picks: &self.local_cm_picks,
        });
        let can_lock = !locked && selecting && self.inspected.is_some_and(|id| lobby.available(id));
        self.screen.bind(
            UiTime::from_micros(at.nanos() / 1000),
            menu::PickView {
                availability: &self.status,
                inspected: self.inspected.map(hero_key),
                can_lock,
                locked,
                remaining_seconds: left.div_ceil(1000),
                revision: self.revision,
                search_query: &self.search_query,
                slots: &self.slots,
                captains,
            },
        )
    }

    pub fn pointer(
        &mut self,
        at: Instant,
        lobby: LobbyView<'_>,
        source: Pointer,
        event: PointerEvent,
    ) -> Result<Option<SelectionAction>, Error> {
        let result =
            self.screen
                .ui
                .pointer(UiTime::from_micros(at.nanos() / 1000), source, event)?;
        let Some(action) = result.activate.and_then(|t| self.screen.action(t)) else {
            return Ok(None);
        };
        let resolve = |key| {
            self.roster
                .iter()
                .copied()
                .find(|id| hero_key(*id) == key)
                .ok_or(Error::StaleHandle)
        };
        let response = match action {
            menu::PickAction::Inspect(key) => {
                let id = resolve(key)?;
                self.inspected = Some(id);
                self.dirty = true;
                self.bind(at, lobby)?;
                SelectionAction::Inspect(id)
            }
            menu::PickAction::LockIn(key) => {
                let id = resolve(key)?;
                if lobby.locked() || !lobby.available(id) {
                    return Ok(None);
                }
                SelectionAction::Submit(Input::LockIn(id))
            }
            menu::PickAction::Random => {
                if lobby.locked() {
                    return Ok(None);
                }
                let Some(key) = self.screen.random_available() else {
                    return Ok(None);
                };
                let id = resolve(key)?;
                if !lobby.available(id) {
                    return Ok(None);
                }
                SelectionAction::Submit(Input::LockIn(id))
            }
            menu::PickAction::ToggleFilter(filter) => {
                self.screen.toggle_filter(filter);
                self.dirty = true;
                self.bind(at, lobby)?;
                return Ok(None);
            }
            menu::PickAction::BecomeCaptain => {
                let Some(slot) = lobby.slot else {
                    return Ok(None);
                };
                SelectionAction::Submit(Input::Draft(DraftAction::SetCaptain(slot)))
            }
            menu::PickAction::CmBan(key) => {
                let id = resolve(key)?;
                if !lobby.available(id) {
                    return Ok(None);
                }
                SelectionAction::Submit(Input::Draft(DraftAction::CmBan(id)))
            }
            menu::PickAction::CmPick(key) => {
                let id = resolve(key)?;
                if !lobby.available(id) {
                    return Ok(None);
                }
                SelectionAction::Submit(Input::Draft(DraftAction::CmPick(id)))
            }
            menu::PickAction::Dashboard => SelectionAction::Dashboard,
            menu::PickAction::Settings => SelectionAction::Settings,
        };
        Ok(Some(response))
    }
}

/// A quotient as `printf` rounds one that is halfway between two digits: to the even one.
fn round_half_even(value: i64, divisor: i64) -> i64 {
    let whole = value.div_euclid(divisor);
    let twice_the_rest = value.rem_euclid(divisor) * 2;
    let is_up = twice_the_rest > divisor || (twice_the_rest == divisor && whole % 2 != 0);
    whole + i64::from(is_up)
}

fn round_div_i64(num: i64, den: i64) -> i64 {
    let half = den / 2;
    if num >= 0 {
        (num + half) / den
    } else {
        (num - half) / den
    }
}

fn fixed_to_millis(value: Fixed) -> i64 {
    let scaled = i64::from(value.raw) * 1000;
    let half = 1_i64 << (Fixed::FRAC_BITS - 1);
    if scaled >= 0 {
        (scaled + half) >> Fixed::FRAC_BITS
    } else {
        (scaled - half) >> Fixed::FRAC_BITS
    }
}

pub fn compute_hero_inspect_stats(
    hero: HeroId,
    complexity: u8,
    roles: [u8; menu::HeroRole::COUNT],
) -> Option<menu::HeroInspectStats> {
    let definition = dotaoss_core::hero_def(hero)?;
    compute_inspect_stats(hero, definition, complexity, roles)
}

fn compute_inspect_stats(
    hero: HeroId,
    definition: &dotaoss_core::HeroDef,
    complexity: u8,
    roles: [u8; menu::HeroRole::COUNT],
) -> Option<menu::HeroInspectStats> {
    let data = dotaoss_core::hero_data(hero)?;
    let attrs = dotaoss_core::attributes_at_level(definition.unit, 1);
    let rate = TickRate::DOTA;
    let attr_regen = dotaoss_core::attribute_regen_at(attrs, rate);
    let per_sec = i64::from(rate.per_second());
    let hp_attr_millis = fixed_to_millis(Fixed {
        raw: (i64::from(attr_regen.hp.raw) * per_sec)
            .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
    });
    let mana_attr_millis = fixed_to_millis(Fixed {
        raw: (i64::from(attr_regen.mana.raw) * per_sec)
            .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
    });
    let armor_millis =
        i64::from(data.armor.0) + fixed_to_millis(dotaoss_core::agility_armor(attrs));
    let primary_dmg = dotaoss_core::primary_damage(attrs, data.primary);
    let damage_min = data.damage_min + primary_dmg;
    let damage_max = data.damage_max + primary_dmg;
    // The page of a hero adds what intelligence gives, though a match multiplies it in.
    let mr_bp = i64::from(
        dotaoss_core::MagicResist::basis_points(data.magic_resist.0 / 10)
            .plus(dotaoss_core::MagicResist::of_intelligence(
                attrs.intelligence,
            ))
            .to_basis_points(),
    );
    Some(menu::HeroInspectStats {
        base_str: round_div_i64(i64::from(data.strength.0), 1000) as i32,
        str_per_level_tenths: round_div_i64(i64::from(data.strength_gain.0), 100) as i32,
        base_agi: round_div_i64(i64::from(data.agility.0), 1000) as i32,
        agi_per_level_tenths: round_div_i64(i64::from(data.agility_gain.0), 100) as i32,
        base_int: round_div_i64(i64::from(data.intelligence.0), 1000) as i32,
        int_per_level_tenths: round_div_i64(i64::from(data.intelligence_gain.0), 100) as i32,
        max_health: data.health + dotaoss_core::strength_health(attrs.strength),
        health_regen_tenths: round_div_i64(
            i64::from(data.health_regen.milli()) + hp_attr_millis,
            100,
        ) as i32,
        max_mana: data.mana + dotaoss_core::intelligence_mana(attrs.intelligence),
        mana_regen_tenths: round_div_i64(i64::from(data.mana_regen.milli()) + mana_attr_millis, 100)
            as i32,
        damage: (damage_min + damage_max) / 2,
        damage_min,
        damage_max,
        armor_tenths: round_div_i64(armor_millis, 100) as i32,
        magic_resistance_tenths: round_half_even(mr_bp, 10) as i32,
        movement_speed: data.move_speed,
        turn_rate_tenths: round_div_i64(i64::from(data.turn_rate.0), 100) as i32,
        attack_rate_hundredths: round_div_i64(i64::from(data.attack_rate.0), 10) as i32,
        base_attack_speed: data.base_attack_speed
            + dotaoss_core::agility_attack_speed(attrs).to_int(),
        attack_range: data.attack_range,
        projectile_speed: data.projectile_speed,
        day_sight_range: data.day_vision,
        night_sight_range: data.night_vision,
        melee: data.melee,
        complexity,
        roles,
    })
}

impl LobbyView<'_> {
    /// The seats as the server tells of them. It assigns them, and starts its own clock when all
    /// are filled.
    pub fn local_room(self, title: gemdota2_ui::PlayerText) -> Result<menu::Lobby, Error> {
        let mut room = menu::Lobby {
            title,
            host: None,
            seats: Default::default(),
            hosted: None,
        };
        let (left, right) = room
            .seats
            .split_at_mut(dotaoss_proto::limits::MAX_SEATS / 2);
        let mut radiant = left.iter_mut();
        let mut dire = right.iter_mut();
        for seat in self.seats {
            let row = match seat.team {
                dotaoss_proto::Team::Radiant => radiant.next(),
                dotaoss_proto::Team::Dire => dire.next(),
                _ => return Err(Error::InvalidBinding("unassigned lobby team")),
            }
            .ok_or(Error::Limit("lobby team rows"))?;
            row.local = self.slot == Some(seat.slot);
            if seat.role.is_some() {
                row.player = Some(gemdota2_ui::PlayerText::new(&seat.name)?);
            }
        }
        Ok(room)
    }
}
