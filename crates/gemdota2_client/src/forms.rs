//! What a unit looks like while a modifier has turned it into something else.
use crate::effects::level_of;
use dotaoss_proto::{EffectId, EffectView, EntityId, UnitTemplateId, UnitView};
use gemdota2_assets::{Appearance, Link, MatchDescriptor, Scale};
use std::collections::BTreeMap;

/// Whose looks an actor has: its template's, or those of the form it is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Look {
    pub template: UnitTemplateId,
    pub form: Option<Link<Appearance>>,
}

impl Look {
    #[must_use]
    pub const fn plain(template: UnitTemplateId) -> Self {
        Self {
            template,
            form: None,
        }
    }
}

/// One form a modifier gives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Form {
    /// The least level of the ability it comes from.
    level: u8,
    pub scale: Scale,
    pub appearance: Link<Appearance>,
}

/// Every form there is, by the modifier that gives it and the level that takes.
#[derive(Clone, Debug, Default)]
pub struct Forms {
    by_effect: BTreeMap<EffectId, Vec<Form>>,
}

impl Forms {
    #[must_use]
    pub fn read(desc: &MatchDescriptor) -> Self {
        let mut by_effect: BTreeMap<EffectId, Vec<Form>> = BTreeMap::new();
        for binding in &desc.forms {
            let mut known = dotaoss_core::EFFECTS.iter().filter(|def| !def.retired);
            let Some(effect) = known.find(|def| def.key == binding.modifier) else {
                continue;
            };
            by_effect.entry(effect.id).or_default().push(Form {
                level: binding.level,
                scale: binding.scale,
                appearance: binding.appearance,
            });
        }
        Self { by_effect }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.by_effect.is_empty()
    }

    /// Every one of them.
    pub fn all(&self) -> impl Iterator<Item = Form> {
        self.by_effect.values().flatten().copied()
    }

    /// The form `unit` is in. What was put on it last is what shows.
    #[must_use]
    pub fn of<'a>(
        &self,
        unit: &UnitView,
        known: impl Fn(EntityId) -> Option<&'a UnitView>,
    ) -> Option<Form> {
        if self.by_effect.is_empty() {
            return None;
        }
        let mut worn = unit.effects.iter().rev();
        worn.find_map(|worn| self.given(worn, unit, &known))
    }

    fn given<'a>(
        &self,
        worn: &EffectView,
        unit: &UnitView,
        known: impl Fn(EntityId) -> Option<&'a UnitView>,
    ) -> Option<Form> {
        let forms = self.by_effect.get(&worn.id)?;
        let caster = match worn.caster {
            Some(caster) if caster != unit.id => known(caster),
            _ => Some(unit),
        };
        // One whose ability is not known looks as it first does.
        let level = level_of(caster, worn.inflictor).unwrap_or(1).max(1);
        let reached = forms.iter().rev().find(|form| form.level <= level);
        reached.or(forms.first()).copied()
    }
}
