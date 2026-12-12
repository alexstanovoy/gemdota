//! Rust binding of installed ability buttons. Layout, paint and pointer
//! capture stay in Panorama. The binding keeps the displayed observation.
use crate::api::{Action, Input, Instant, Presented, WorldFrame};
use alloc::vec::Vec;
use bota_proto::{AbilityId, AbilitySlot, Aim, EntityId, SlotId, Target};
use gemdota2_ui::{ActionId, Error, PanelId, Pointer, PointerEvent, Ui, UiTime, Work};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Binding {
    actor: EntityId,
    layout: u32,
    ability: AbilityId,
    slot: AbilitySlot,
    aim: Aim,
}

pub struct AbilityPress {
    stamp: Presented,
    binding: Binding,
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

pub struct AbilityBar {
    ui: Ui,
    buttons: Vec<Button>,
    shown: Option<Presented>,
}

fn ui_time(at: Instant) -> UiTime {
    UiTime::from_micros(at.nanos() / 1000)
}

impl AbilityBar {
    pub fn new(ui: Ui, panels: Vec<PanelId>) -> Result<Self, Error> {
        if panels.len() > bota_proto::limits::MAX_ABILITY_SLOTS {
            return Err(Error::Limit("ability buttons"));
        }
        for (i, panel) in panels.iter().enumerate() {
            ui.panel(*panel)?;
            if panels[..i].contains(panel) {
                return Err(Error::AmbiguousPanel("ability button".into()));
            }
        }
        let buttons = panels
            .into_iter()
            .map(|panel| Button {
                panel,
                binding: None,
                revision: 0,
            })
            .collect();
        Ok(Self {
            ui,
            buttons,
            shown: None,
        })
    }

    pub fn ui(&self) -> &Ui {
        &self.ui
    }

    pub fn bind(
        &mut self,
        at: Instant,
        frame: &WorldFrame<'_>,
        seat: SlotId,
    ) -> Result<Work, Error> {
        let stamp = frame.presented();
        let changed_feed = self.shown.is_some_and(|p| {
            (p.match_id, p.viewer, p.epoch) != (stamp.match_id, stamp.viewer, stamp.epoch)
        });
        let actor = frame.hero(seat).map(|hero| hero.observation());
        let mut slots = actor.into_iter().flat_map(|unit| {
            unit.abilities
                .iter()
                .enumerate()
                .filter(|(_, ability)| ability.visible)
                .map(move |(slot, ability)| (unit, slot, ability))
        });
        for (index, button) in self.buttons.iter_mut().enumerate() {
            let visible = slots.next();
            let binding = visible.map(|(unit, slot, ability)| Binding {
                actor: unit.id,
                layout: unit.ability_layout_epoch,
                ability: ability.id,
                slot: AbilitySlot(slot as u8),
                aim: ability.aim,
            });
            if changed_feed || button.binding != binding {
                button.revision = button
                    .revision
                    .checked_add(1)
                    .ok_or(Error::Limit("ability binding revision"))?;
                button.binding = binding;
                self.ui.bind_action(
                    button.panel,
                    binding.map(|_| ActionId::new(index as u32, button.revision)),
                )?;
            }
            self.ui.set_enabled(
                button.panel,
                visible.is_some_and(|(_, _, a)| !a.passive && a.enabled != Some(false)),
            )?;
        }
        if slots.next().is_some() {
            return Err(Error::Limit("missing ability button"));
        }
        self.shown = Some(stamp);
        self.ui.present(ui_time(at))
    }

    pub fn pointer(
        &mut self,
        at: Instant,
        source: Pointer,
        event: PointerEvent,
    ) -> Result<Option<AbilityPress>, Error> {
        let Some(target) = self.ui.pointer(ui_time(at), source, event)?.activate else {
            return Ok(None);
        };
        let Some(action) = target.action else {
            return Ok(None);
        };
        let Some(button) = self.buttons.get(action.key() as usize) else {
            return Ok(None);
        };
        if button.panel != target.panel
            || action.revision() != button.revision
            || !self.ui.is_current(target)
        {
            return Ok(None);
        }
        Ok(self
            .shown
            .zip(button.binding)
            .map(|(stamp, binding)| AbilityPress { stamp, binding }))
    }
}
