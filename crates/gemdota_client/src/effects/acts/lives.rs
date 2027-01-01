//! What starts the systems of facts that are no acts: who comes into the world and who leaves it, by
//! whose hand, and who is struck while they wear something.

use super::{
    CueSubject, EffectStage, EntityId, EventKind, Fallen, FxVec3, Growth, Inflictor, Kind, Known,
    MOST_MISSED_MICROS, Parties, Subject, TerrainGrid, TickContext, Trigger, UnitKind, UnitView,
    Vec2, WorldPoint, WorldView, are_foes, facing_quat, is_copy, level_of, stacks_of, world_pos,
};
use dotaoss_proto::{GoldWhy, Payment};

/// Most facts of one tick that show. A wave dies at once now and then, but not three.
const MOST_TOLD: usize = 24;

/// A fact that starts something, and who and what it is about.
type Told = (Trigger, Subject, Parties);

impl EffectStage {
    /// Starts what the births, the deaths and the blows of a tick set off.
    pub(super) fn observe_lives(
        &mut self,
        terrain: &TerrainGrid,
        ctx: &TickContext<'_>,
        view: &WorldView,
        micros: i64,
    ) {
        let mut told: Vec<Told> = Vec::new();
        for fact in ctx.facts() {
            let sub = CueSubject::of(fact.event(), view);
            let ground = |at: Vec2| world_pos(WorldPoint::at(at, terrain.height_at(at)));
            let at = sub.at.map(ground);
            match fact.event() {
                EventKind::Died { .. } => {
                    let known = sub.on.and_then(|unit| self.known(unit, view));
                    if known.is_some_and(|known| known.kind == UnitKind::Hero) {
                        self.fallen = sub.on.map(|unit| Fallen {
                            unit,
                            stood: known.and_then(|known| known.stance),
                            at: micros,
                        });
                    }
                    told.extend(self.life(Trigger::Death, sub, at, view));
                    told.extend(self.kills(sub, view));
                }
                EventKind::UnitSpawned { .. } | EventKind::UnitRespawned { .. } => {
                    told.extend(self.life(Trigger::Spawn, sub, at, view));
                }
                EventKind::Damaged { .. } => told.extend(self.wounds(sub, view)),
                EventKind::Paid { payment, .. } => told.extend(self.bonus(sub, *payment, view)),
                EventKind::ShrineActivated { .. } => {
                    told.extend(self.life(Trigger::Proc, sub, at, view));
                }
                EventKind::GateWarped { unit, .. } => {
                    // Of who is out of sight nobody sees the channel end that asks for it.
                    let just = 0..=MOST_MISSED_MICROS;
                    self.passed_gates
                        .retain(|_, passed| just.contains(&(micros - *passed)));
                    self.passed_gates.extend(unit.map(|unit| (unit, micros)));
                }
                _ => {}
            }
        }
        for (on, subject, parties) in told.into_iter().take(MOST_TOLD) {
            self.start_cues(on, subject, parties, None, [micros; 2]);
        }
    }

    /// Who a unit is, or was on the last frame that had it.
    fn known(&self, unit: EntityId, view: &WorldView) -> Option<Known> {
        let known = self.known_units.get(&unit).copied();
        view.unit(unit).map_or(known, |unit| {
            Some(Known {
                stance: known.and_then(|known| known.stance),
                template: unit.template,
                level: self.level_told_of(unit),
                kind: unit.kind,
                team: unit.team,
                on_dire_ground: known.is_some_and(|known| known.on_dire_ground),
            })
        })
    }

    /// The level of the ability that the births and deaths of a unit look different by.
    pub(super) fn level_told_of(&self, unit: &UnitView) -> Option<u8> {
        let subject = Subject::Unit(unit.template?);
        let told = [Trigger::Death, Trigger::Spawn].into_iter();
        let told = told.flat_map(|on| self.book.of(on, subject));
        let mut leveled = told.filter(|entry| entry.cue.level.is_some());
        level_of(Some(unit), leveled.next()?.of)
    }

    /// Whom something is done to.
    fn done_to(&self, unit: Option<EntityId>, view: &WorldView) -> Parties {
        let known = unit.and_then(|unit| self.known(unit, view));
        Parties {
            target: unit,
            target_stood: known.and_then(|known| known.stance),
            kind: known.map(|known| known.kind.into()),
            ..Parties::default()
        }
    }

    /// The beginning or the end of a unit.
    fn life(
        &self,
        on: Trigger,
        sub: CueSubject,
        at: Option<FxVec3>,
        view: &WorldView,
    ) -> Option<Told> {
        let unit = sub.on?;
        let known = self.known(unit, view)?;
        let subject = Subject::Unit(known.template?);
        let parties = Parties {
            level: known.level,
            on_dire_ground: known.on_dire_ground,
            caster: sub.by,
            bearer: Some(unit),
            point: at,
            is_copy: view.unit(unit).is_some_and(is_copy),
            ..self.done_to(Some(unit), view)
        };
        Some((on, subject, parties))
    }

    /// What somebody gets for a unit that fell besides the bounty on it.
    fn bonus(&self, sub: CueSubject, payment: Payment, view: &WorldView) -> Option<Told> {
        let Payment::Gold {
            amount,
            why: GoldWhy::FlagbearerBonus,
            ..
        } = payment
        else {
            return None;
        };
        let fallen = self.known(sub.on?, view)?;
        let parties = Parties {
            caster: sub.by,
            bearer: sub.by,
            paid: u32::try_from(amount).ok()?,
            ..self.done_to(sub.on, view)
        };
        Some((Trigger::Bonus, Subject::Unit(fallen.template?), parties))
    }

    /// Everything that who kills has for it: what they have learned and what they wear.
    fn kills(&self, sub: CueSubject, view: &WorldView) -> Vec<Told> {
        let Some(unit) = sub.by.and_then(|by| view.unit(by)) else {
            return Vec::new();
        };
        let learned = unit.abilities.iter().filter(|held| held.level != Some(0));
        let learned = learned.map(|held| (Subject::Ability(held.id), Some(held.id), unit));
        let worn = unit.effects.iter().map(|worn| {
            let of = match worn.inflictor {
                Some(Inflictor::Ability(ability)) => Some(ability),
                _ => None,
            };
            let caster = worn.caster.and_then(|caster| view.unit(caster));
            (Subject::Effect(worn.id), of, caster.unwrap_or(unit))
        });
        let has = |subject| !self.book.of(Trigger::Kill, subject).is_empty();
        let own = learned.chain(worn).filter(|(subject, ..)| has(*subject));
        own.map(|(subject, of, owner)| {
            let parties = Parties {
                caster: Some(unit.id),
                bearer: Some(unit.id),
                is_copy: is_copy(unit),
                level: level_of(Some(owner), of.map(Inflictor::Ability)),
                growth: Growth::of(view, owner.id),
                stacks: match subject {
                    Subject::Effect(effect) => stacks_of(unit, effect),
                    _ => 0,
                },
                ..self.done_to(sub.on, view)
            };
            (Trigger::Kill, subject, parties)
        })
        .collect()
    }

    /// What a unit wears or has learned that shows whenever it is damaged. Who did it is the target
    /// of that.
    fn wounds(&self, sub: CueSubject, view: &WorldView) -> Vec<Told> {
        let Some(unit) = sub.on.and_then(|on| view.unit(on)) else {
            return Vec::new();
        };
        let has = |subject| !self.book.of(Trigger::Struck, subject).is_empty();
        let aside = sub
            .by
            .and_then(|by| Some(aside_of(unit, view.unit(by)?.pos)));
        let mut told: Vec<Told> = Vec::new();
        for held in unit.abilities.iter().filter(|held| held.level != Some(0)) {
            let subject = Subject::Ability(held.id);
            if !has(subject) {
                continue;
            }
            let of = Some(Inflictor::Ability(held.id));
            let parties = Parties {
                caster: Some(unit.id),
                bearer: Some(unit.id),
                aside,
                is_copy: is_copy(unit),
                level: level_of(Some(unit), of),
                growth: Growth::of(view, unit.id),
                kind: Some(Kind::of(unit)),
                ..self.done_to(sub.by, view)
            };
            told.push((Trigger::Struck, subject, parties));
        }
        for worn in &unit.effects {
            let subject = Subject::Effect(worn.id);
            if !has(subject) || told.iter().any(|(_, known, _)| *known == subject) {
                continue;
            }
            let caster = worn.caster.and_then(|caster| view.unit(caster));
            let parties = Parties {
                caster: worn.caster,
                bearer: Some(unit.id),
                foes: are_foes(unit, caster),
                aside,
                is_copy: caster.is_some_and(is_copy),
                of: worn.inflictor,
                level: level_of(caster, worn.inflictor),
                growth: caster.map_or_else(Growth::default, |unit| Growth::of(view, unit.id)),
                stacks: stacks_of(unit, worn.id),
                // It is told of who bears it, whoever struck them.
                kind: Some(Kind::of(unit)),
                ..self.done_to(sub.by, view)
            };
            told.push((Trigger::Struck, subject, parties));
        }
        told
    }
}

/// How many degrees away from the way a unit faces something is.
fn aside_of(unit: &UnitView, place: Vec2) -> f32 {
    let [from, to] = [unit.pos, place].map(|at| FxVec3::new(at.x.to_f32(), at.y.to_f32(), 0.0));
    let ahead = facing_quat(unit.facing) * FxVec3::X;
    let along = (to - from).try_normalize().unwrap_or(ahead).dot(ahead);
    libm::acosf(along.clamp(-1.0, 1.0)).to_degrees()
}

/// What is done to a unit, as far as the systems of a fact tell units apart.
impl From<UnitKind> for Kind {
    fn from(kind: UnitKind) -> Self {
        use UnitKind::{CreepFlagbearer, CreepMelee, CreepRanged, CreepSiege, Hero};
        match kind {
            Hero => Self::Hero,
            CreepMelee | CreepFlagbearer | CreepRanged | CreepSiege => Self::LaneCreep,
            _ => Self::Other,
        }
    }
}

impl Kind {
    pub(in crate::effects) fn of(unit: &UnitView) -> Self {
        unit.kind.into()
    }
}
