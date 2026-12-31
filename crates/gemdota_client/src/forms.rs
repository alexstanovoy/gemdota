//! What a unit looks like while something has turned it into something else.
use crate::effects::{level_of, levels_by_scepter};
use dotaoss_proto::{
    AbilityId, EffectId, EffectView, EntityId, HeroId, Team, UnitTemplateId, UnitView,
};
use gemdota_assets::{
    Appearance, FormBinding, FormCause, FormSide, Link, MatchDescriptor, PoseCue, Scale,
};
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
    /// Whose units take it. None for those of anyone.
    side: Option<Team>,
    pub scale: Scale,
    /// The radius of a ball that rolls, in world units.
    pub roll: Option<u16>,
    /// Whether the portrait shows the unit itself, as the portrait of the form lights it.
    pub shows_own_face: bool,
    outlasts_death: bool,
    pub appearance: Link<Appearance>,
}

impl Form {
    fn read(binding: &FormBinding) -> Self {
        Self {
            level: binding.level,
            side: binding.side.map(|side| match side {
                FormSide::Radiant => Team::Radiant,
                FormSide::Dire => Team::Dire,
            }),
            scale: binding.scale,
            roll: binding.roll,
            shows_own_face: binding.shows_own_face,
            // What was learned stays learned.
            outlasts_death: binding.outlasts_death || binding.cause != FormCause::Modifier,
            appearance: binding.appearance,
        }
    }

    fn is_for(&self, unit: &UnitView) -> bool {
        self.side.is_none_or(|side| side == unit.team)
    }
}

/// Every form there is, by what gives it and the level that takes.
#[derive(Clone, Debug, Default)]
pub struct Forms {
    by_effect: BTreeMap<EffectId, Vec<Form>>,
    /// Whether it takes a night, and the form.
    by_ability: BTreeMap<AbilityId, Vec<(bool, Form)>>,
    /// What units are by themselves.
    by_unit: BTreeMap<UnitTemplateId, Vec<Form>>,
    /// Which of these abilities a hero is born with.
    innate: BTreeMap<HeroId, Vec<AbilityId>>,
    /// What moves the pose parameters of each.
    poses: BTreeMap<Link<Appearance>, Vec<PoseCue>>,
}

/// The abilities that every `hero` of this kind has from the start.
fn innates_of(hero: &dotaoss_core::HeroDef) -> impl Iterator<Item = AbilityId> {
    let dealt = hero.abilities.iter().chain(&hero.innate).copied();
    dealt.filter(|&ability| dotaoss_core::is_hero_innate(ability))
}

impl Forms {
    #[must_use]
    pub fn read(desc: &MatchDescriptor) -> Self {
        let mut forms = Self::default();
        for binding in &desc.forms {
            let form = Form::read(binding);
            if !binding.poses.is_empty() {
                forms.poses.insert(form.appearance, binding.poses.clone());
            }
            let is_nightly = match binding.cause {
                FormCause::Modifier => {
                    let mut known = dotaoss_core::EFFECTS.iter().filter(|def| !def.retired);
                    let effect = known.find(|def| def.key == binding.name);
                    if let Some(effect) = effect {
                        forms.by_effect.entry(effect.id).or_default().push(form);
                    }
                    continue;
                }
                FormCause::Unit => {
                    if let Some(unit) = UnitTemplateId::from_key(&binding.name) {
                        forms.by_unit.entry(unit).or_default().push(form);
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
        for hero in &dotaoss_core::HEROES {
            let turning = innates_of(hero).filter(|ability| forms.by_ability.contains_key(ability));
            let turning: Vec<_> = turning.collect();
            if !turning.is_empty() {
                forms.innate.insert(hero.id, turning);
            }
        }
        forms
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.by_effect.is_empty() && self.by_ability.is_empty() && self.by_unit.is_empty()
    }

    /// What moves the pose parameters of the model of a form.
    #[must_use]
    pub fn poses(&self, form: Link<Appearance>) -> &[PoseCue] {
        self.poses.get(&form).map_or(&[], Vec::as_slice)
    }

    /// Every one of them.
    pub fn all(&self) -> impl Iterator<Item = Form> {
        let learned = self.by_ability.values().flatten().map(|&(_, form)| form);
        let born = self.by_unit.values().flatten().copied();
        let given = self.by_effect.values().flatten().copied();
        given.chain(learned).chain(born)
    }

    /// The form `unit` is in. What was put on it last is what shows, and over what it learned.
    #[must_use]
    pub fn of<'a>(
        &self,
        unit: &UnitView,
        known: impl Fn(EntityId) -> Option<&'a UnitView>,
        has_scepter: impl Fn(&UnitView) -> bool,
        is_night: bool,
    ) -> Option<Form> {
        self.each_of(unit, &known, &has_scepter, is_night).next()
    }

    /// The form `unit` will lie in once it is dead.
    #[must_use]
    pub fn of_corpse<'a>(
        &self,
        unit: &UnitView,
        known: impl Fn(EntityId) -> Option<&'a UnitView>,
        has_scepter: impl Fn(&UnitView) -> bool,
        is_night: bool,
    ) -> Option<Form> {
        let mut forms = self.each_of(unit, &known, &has_scepter, is_night);
        forms.find(|form| form.outlasts_death)
    }

    fn each_of<'a>(
        &self,
        unit: &UnitView,
        known: &impl Fn(EntityId) -> Option<&'a UnitView>,
        has_scepter: &impl Fn(&UnitView) -> bool,
        is_night: bool,
    ) -> impl Iterator<Item = Form> {
        let worn = unit.effects.iter().rev();
        let given = worn.filter_map(move |worn| self.given(worn, unit, known, has_scepter));
        let forms = given.chain(self.owned(unit, is_night));
        let born = unit.template.and_then(|unit| self.by_unit.get(&unit));
        let forms = forms.chain(born.into_iter().flatten().copied());
        forms.filter(|form| form.is_for(unit))
    }

    /// The forms that come from the abilities of `unit` itself. The level of one that it was not
    /// born with is not told of a unit of the other side, and such a form does not show there. The
    /// simulator leaves innates out of a bar that has no room for them, so what a hero is tells of
    /// these.
    fn owned(&self, unit: &UnitView, is_night: bool) -> impl Iterator<Item = Form> {
        let innate = unit.hero.and_then(|hero| self.innate.get(&hero));
        let innate = innate.map_or(&[][..], Vec::as_slice);
        let told = |ability| {
            let told = unit.abilities.iter().find(|told| told.id == ability);
            told?.level
        };
        let learned = unit.abilities.iter().map(|ability| ability.id);
        let learned = learned.filter(|ability| !innate.contains(ability));
        let learned = learned.map(move |ability| (ability, told(ability)));
        let born_with = innate.iter().copied();
        let born_with = born_with.map(move |ability| (ability, told(ability).or(Some(1))));
        let owned = learned.chain(born_with);
        owned.filter_map(move |(ability, level)| self.of_ability(ability, level?, is_night))
    }

    fn given<'a>(
        &self,
        worn: &EffectView,
        unit: &UnitView,
        known: &impl Fn(EntityId) -> Option<&'a UnitView>,
        has_scepter: &impl Fn(&UnitView) -> bool,
    ) -> Option<Form> {
        let forms = self.by_effect.get(&worn.id)?;
        let caster = match worn.caster {
            Some(caster) if caster != unit.id => known(caster),
            _ => Some(unit),
        };
        // One whose ability is not known looks as it first does.
        let level = level_of(caster, worn.inflictor).unwrap_or(1).max(1);
        let raised = caster.is_some_and(has_scepter);
        let level = if raised {
            level.saturating_add(levels_by_scepter(worn.inflictor))
        } else {
            level
        };
        let own = || forms.iter().filter(|form| form.is_for(unit));
        let reached = own().rev().find(|form| form.level <= level);
        reached.or(own().next()).copied()
    }

    fn of_ability(&self, ability: AbilityId, level: u8, is_night: bool) -> Option<Form> {
        let forms = self.by_ability.get(&ability)?;
        let mut reached = forms.iter().rev().filter(|(_, form)| form.level <= level);
        let (_, form) = reached.find(|(is_nightly, _)| is_night || !is_nightly)?;
        Some(*form)
    }
}

#[cfg(test)]
pub(crate) mod tests;
