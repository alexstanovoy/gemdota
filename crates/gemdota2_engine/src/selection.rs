//! Lobby-authorized hero selection. Inspection is local until the stock lock
//! button fires. Admission checks the current roster once more in ClientApp.
use crate::api::{Input, Instant, LobbyView};
use alloc::vec::Vec;
use dotaoss_proto::{Attribute, HeroId, PickPhase};
use gemdota2_ui::{
    Error, Image, Locale, PanelId, Pointer, PointerEvent, Stock, Ui, UiTime, Work, hud, menu,
};

pub enum SelectionAction {
    Inspect(HeroId),
    Submit(Input),
    Settings,
    Dashboard,
}

pub struct SelectionScreen {
    screen: menu::HeroPick,
    roster: Vec<HeroId>,
    status: Vec<menu::Availability>,
    inspected: Option<HeroId>,
    locked: bool,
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
        mut portrait: impl FnMut(HeroId) -> Option<Image>,
    ) -> Result<Self, Error> {
        if roster.len() > dotaoss_core::HERO_COUNT {
            return Err(Error::Limit("hero pool"));
        }
        let mut cards = Vec::with_capacity(roster.len());
        for &hero in roster {
            let definition =
                dotaoss_core::hero_def(hero).ok_or(Error::InvalidBinding("unknown hero"))?;
            let attribute = match definition.unit.primary {
                Some(Attribute::Agility) => menu::Attribute::Agility,
                Some(Attribute::Intelligence) => menu::Attribute::Intelligence,
                Some(Attribute::Strength) => menu::Attribute::Strength,
                None => menu::Attribute::Universal,
            };
            cards.push(menu::Hero {
                id: hero_key(hero),
                attribute,
                name: locale.token(definition.key)?,
                portrait: portrait(hero),
            });
        }
        Ok(Self {
            screen: menu::HeroPick::mount(stock, &cards)?,
            roster: roster.to_vec(),
            status: alloc::vec![menu::Availability::Unavailable;roster.len()],
            inspected: None,
            locked: false,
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

    pub fn resize(&mut self, viewport: gemdota2_ui::Viewport) {
        self.screen.ui.resize(viewport);
    }

    pub fn bind(&mut self, at: Instant, lobby: LobbyView<'_>) -> Result<Work, Error> {
        let (left, selecting) = match lobby.pick {
            PickPhase::Selecting { left_ms } | PickPhase::Late { left_ms } => (*left_ms, true),
            PickPhase::Tactical { left_ms } => (*left_ms, false),
            _ => (0, false),
        };
        let locked = !selecting || lobby.locked();
        self.dirty |= locked != self.locked;
        self.locked = locked;
        for (&id, slot) in self.roster.iter().zip(&mut self.status) {
            let state = if !lobby.heroes.contains(&id) {
                menu::Availability::Unavailable
            } else if lobby.available(id) {
                menu::Availability::Available
            } else {
                menu::Availability::Picked
            };
            self.dirty |= state != *slot;
            *slot = state;
        }
        if self.dirty {
            self.revision = self
                .revision
                .checked_add(1)
                .ok_or(Error::Limit("pick revisions"))?;
            self.dirty = false;
        }
        self.screen.bind(
            UiTime::from_micros(at.nanos() / 1000),
            menu::PickView {
                availability: &self.status,
                inspected: self.inspected.map(hero_key),
                can_lock: !locked && self.inspected.is_some_and(|id| lobby.available(id)),
                locked,
                remaining_seconds: left.div_ceil(1000),
                revision: self.revision,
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
            menu::PickAction::Dashboard => SelectionAction::Dashboard,
            menu::PickAction::Settings => SelectionAction::Settings,
        };
        Ok(Some(response))
    }
}

impl LobbyView<'_> {
    /// An address-based server assigns fixed seats. Metadata comes from the
    /// host, and dotaoss starts its own clock when all seats are filled.
    pub fn local_room(
        self,
        title: gemdota2_ui::PlayerText,
        host: gemdota2_ui::PlayerText,
    ) -> Result<menu::Lobby, Error> {
        let mut room = menu::Lobby {
            title,
            host,
            seats: Default::default(),
            can_start: false,
            can_edit: false,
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
