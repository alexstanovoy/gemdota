//! What a unit looks like while something has turned it into something else.
use crate::effects::level_of;
use dotaoss_proto::{
    AbilityId, AbilityView, EffectId, EffectView, EntityId, UnitTemplateId, UnitView,
};
use gemdota2_assets::{Appearance, FormBinding, FormCause, Link, MatchDescriptor, Scale};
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

/// One form a unit may take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Form {
    /// The least level of the ability it comes from.
    level: u8,
    pub scale: Scale,
    /// How far over the ground the model is held, in units of the model.
    pub lift: u16,
    /// Whether the portrait shows the unit itself, as the portrait of the form lights it.
    pub shows_own_face: bool,
    outlasts_death: bool,
    pub appearance: Link<Appearance>,
}

impl Form {
    fn read(binding: &FormBinding) -> Self {
        Self {
            level: binding.level,
            scale: binding.scale,
            lift: binding.lift,
            shows_own_face: binding.shows_own_face,
            // What was learned stays learned.
            outlasts_death: binding.outlasts_death || binding.cause != FormCause::Modifier,
            appearance: binding.appearance,
        }
    }
}

/// Every form there is, by what gives it and the level that takes.
#[derive(Clone, Debug, Default)]
pub struct Forms {
    by_effect: BTreeMap<EffectId, Vec<Form>>,
    /// Whether it takes a night, and the form.
    by_ability: BTreeMap<AbilityId, Vec<(bool, Form)>>,
}

impl Forms {
    #[must_use]
    pub fn read(desc: &MatchDescriptor) -> Self {
        let mut forms = Self::default();
        for binding in &desc.forms {
            let form = Form::read(binding);
            let is_nightly = match binding.cause {
                FormCause::Modifier => {
                    let mut known = dotaoss_core::EFFECTS.iter().filter(|def| !def.retired);
                    let effect = known.find(|def| def.key == binding.name);
                    if let Some(effect) = effect {
                        forms.by_effect.entry(effect.id).or_default().push(form);
                    }
                    continue;
                }
                FormCause::Ability => false,
                FormCause::AbilityAtNight => true,
            };
            let mut known = dotaoss_core::ABILITIES.iter();
            if let Some(ability) = known.find(|def| def.key == binding.name) {
                let of_ability = forms.by_ability.entry(ability.id).or_default();
                of_ability.push((is_nightly, form));
            }
        }
        forms
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.by_effect.is_empty() && self.by_ability.is_empty()
    }

    /// Every one of them.
    pub fn all(&self) -> impl Iterator<Item = Form> {
        let learned = self.by_ability.values().flatten().map(|&(_, form)| form);
        self.by_effect.values().flatten().copied().chain(learned)
    }

    /// The form `unit` is in. What was put on it last is what shows, and over what it learned.
    #[must_use]
    pub fn of<'a>(
        &self,
        unit: &UnitView,
        known: impl Fn(EntityId) -> Option<&'a UnitView>,
        is_night: bool,
    ) -> Option<Form> {
        self.each_of(unit, &known, is_night).next()
    }

    /// The form `unit` will lie in once it is dead.
    #[must_use]
    pub fn of_corpse<'a>(
        &self,
        unit: &UnitView,
        known: impl Fn(EntityId) -> Option<&'a UnitView>,
        is_night: bool,
    ) -> Option<Form> {
        let mut forms = self.each_of(unit, &known, is_night);
        forms.find(|form| form.outlasts_death)
    }

    fn each_of<'a>(
        &self,
        unit: &UnitView,
        known: &impl Fn(EntityId) -> Option<&'a UnitView>,
        is_night: bool,
    ) -> impl Iterator<Item = Form> {
        let worn = unit.effects.iter().rev();
        let given = worn.filter_map(move |worn| self.given(worn, unit, known));
        let learned = unit.abilities.iter();
        given.chain(learned.filter_map(move |ability| self.learned(ability, is_night)))
    }

    fn given<'a>(
        &self,
        worn: &EffectView,
        unit: &UnitView,
        known: &impl Fn(EntityId) -> Option<&'a UnitView>,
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

    /// None of a unit of the other side, whose levels are not told.
    fn learned(&self, ability: &AbilityView, is_night: bool) -> Option<Form> {
        let forms = self.by_ability.get(&ability.id)?;
        let level = ability.level?;
        let mut reached = forms.iter().rev().filter(|(_, form)| form.level <= level);
        let (_, form) = reached.find(|(is_nightly, _)| is_night || !is_nightly)?;
        Some(*form)
    }
}

#[cfg(test)]
mod tests;
