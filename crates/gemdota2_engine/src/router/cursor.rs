//! Which cursor lies over the world, as build 7029 has it: what the next click orders, and whether
//! it is an ally or an enemy that it lies over.
use super::{InputRouter, Intent, Pending};
use crate::{
    api::{Picker, WorldFrame},
    input::{Binding, CastSlot, item_at},
};
use dotaoss_core::{
    Catalogue, TargetTeam,
    admission::{Facts, TargetQuery, Verdict},
    item_def, map_of, rules_for_rate,
};
use dotaoss_proto::{Aim, Fixed, RejectReason, StatusFlags, Target, UnitView, Vec2};
use gemdota2_assets::CursorKind;

impl InputRouter {
    #[must_use]
    pub fn cursor(&self, ray: &Picker<'_, '_>) -> CursorKind {
        let frame = ray.frame();
        let under = ray.hit().and_then(|hit| frame.unit(hit.id()));
        let under = under.map(|unit| unit.observation());
        let of_side = |own, enemy| match under {
            Some(unit) if frame.perspective().viewer() == Some(unit.team) => own,
            _ => enemy,
        };
        let Some(pending) = &self.pending else {
            return match under {
                _ if self.learn => CursorKind::LearnAbility,
                None => CursorKind::Default,
                // Nobody is an enemy of who only watches.
                Some(_) if frame.perspective().viewer().is_none() => CursorKind::Default,
                Some(_) => of_side(CursorKind::Ally, CursorKind::Enemy),
            };
        };
        match pending.intent {
            Intent::Move | Intent::MoveDirection | Intent::Patrol => CursorKind::Move,
            Intent::Scan => CursorKind::Spell,
            Intent::Attack => match under {
                None => CursorKind::Attack,
                Some(unit) if pending.refuses(frame, Target::Unit(unit.id)) => {
                    CursorKind::AttackIllegal
                }
                Some(_) => of_side(CursorKind::AttackAlly, CursorKind::AttackEnemy),
            },
            Intent::Spell(binding) => {
                let ground = ray.ground().ok();
                let (spot, target) = match (binding.aim, under) {
                    (Some(Aim::Vector), _) => pending.vector(binding, ray).ok().unzip(),
                    (Some(Aim::Point), _) => (ground, ground.map(Target::Pos)),
                    (_, unit) => (ground, unit.map(|unit| Target::Unit(unit.id))),
                };
                if target.is_some_and(|target| pending.refuses(frame, target)) {
                    CursorKind::SpellIllegal
                } else if (spot.or(ground)).is_some_and(|spot| self.is_out_of_reach(frame, spot)) {
                    CursorKind::SpellWalk
                } else if under.is_none() {
                    CursorKind::Spell
                } else {
                    of_side(CursorKind::SpellAlly, CursorKind::SpellEnemy)
                }
            }
        }
    }

    /// Whether the unit has to walk before it can cast there. Without a range it never has to.
    fn is_out_of_reach(&self, frame: &WorldFrame<'_>, spot: Vec2) -> bool {
        let Some((unit, range)) = self.reach(frame) else {
            return false;
        };
        let unit = frame.unit(unit);
        unit.is_some_and(|unit| !unit.observation().pos.within(spot, Fixed::from_int(range)))
    }
}

impl Pending {
    /// Whether the order does nothing to this unit, though the server takes it: an attack harms
    /// neither its giver nor who is invulnerable, and an item works on the side its table tells.
    fn is_lost_on(&self, frame: &WorldFrame<'_>, unit: &UnitView) -> bool {
        let Some(actor) = self.actor.and_then(|id| frame.unit(id)) else {
            return false;
        };
        let actor = actor.observation();
        match self.intent {
            Intent::Attack => {
                unit.id == actor.id || unit.statuses.bits & StatusFlags::INVULNERABLE != 0
            }
            Intent::Spell(Binding {
                slot: CastSlot::Item(slot),
                seat,
                ..
            }) => {
                let item = item_at(actor, seat, slot).and_then(|item| item_def(item.id));
                match item.and_then(|item| item.target_team) {
                    Some(TargetTeam::Enemy) => unit.team == actor.team,
                    Some(TargetTeam::Friendly) => unit.team != actor.team,
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// Whether the server would refuse the order for what it is aimed at. That something else is in
    /// its way, such as a cooldown, is told when it is given.
    fn refuses(&self, frame: &WorldFrame<'_>, target: Target) -> bool {
        let marked = match target {
            Target::Unit(id) => frame.unit(id),
            _ => None,
        };
        if marked.is_some_and(|unit| self.is_lost_on(frame, unit.observation())) {
            return true;
        }
        let query = match self.intent {
            Intent::Attack => TargetQuery::Attack,
            Intent::Spell(binding) => match binding.slot {
                CastSlot::Ability(slot) => TargetQuery::Cast(slot),
                CastSlot::Item(slot) => TargetQuery::Use(slot),
            },
            Intent::Move | Intent::MoveDirection | Intent::Patrol | Intent::Scan => return false,
        };
        let view = frame.shop_view();
        let Some(player) = view.player(self.seat) else {
            return false;
        };
        let facts = Facts::new(
            view,
            player,
            map_of(frame.map_id()),
            rules_for_rate(frame.map_id(), frame.preset(), frame.rate()),
            Catalogue::FULL,
            frame.cheats().is_some(),
        );
        matches!(
            facts.prepare(self.actor, query).check(target),
            Verdict::Illegal(
                RejectReason::UnknownTarget
                    | RejectReason::WrongTargetKind
                    | RejectReason::ClosedGround
            )
        )
    }
}
