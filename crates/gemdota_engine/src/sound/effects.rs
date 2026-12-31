//! What is heard once as an effect is put on a unit in sight, or as it goes away. No fact tells of
//! either, so one tick is held against the last.
use super::{Part, change, desk::Turns, facts::Tick};
use alloc::collections::BTreeMap;
use dotaoss_proto::{EffectId, EntityId, Inflictor};
use gemdota_audio::{Error, Key, Origins, Request, Source, Trigger};

/// One effect on one bearer. The last number tells apart those of one kind.
type Place = (EntityId, EffectId, u32);

/// What of an effect is still asked for once it is gone.
#[derive(Clone, Copy)]
pub(super) struct Laid {
    by: Inflictor,
    caster: Option<EntityId>,
    turns: Turns,
}

/// The effects with such a sound, as the last tick showed them.
pub(super) type Effects = BTreeMap<Place, Laid>;

impl Tick<'_> {
    pub(super) fn effects(&mut self) -> Result<(), Error> {
        let mut now = Effects::new();
        for unit in &self.view.units {
            for effect in &unit.effects {
                if let Some((by, turns)) = effect.inflictor.zip(self.desk.turns(effect.id)) {
                    let caster = effect.caster;
                    let laid = Laid { by, caster, turns };
                    now.insert((unit.id, effect.id, effect.key), laid);
                }
            }
        }
        let before = core::mem::take(&mut self.scene.effects);
        for (place, laid) in &now {
            // What a unit bore as it came into sight was put on before that.
            if !before.contains_key(place) && self.scene.before(place.0).is_some() {
                self.turn(*place, *laid, laid.turns.applied, Part::EffectApplied)?;
            }
        }
        for (place, laid) in &before {
            // What the fog hides may well go on, and it hides no unit from its own side.
            let bearer = place.0;
            let is_told = self.view.unit(bearer).is_some()
                || self.digest.poses.contains_key(&bearer)
                || self.is_friend(bearer);
            if is_told && !now.contains_key(place) {
                self.turn(*place, *laid, laid.turns.removed, Part::EffectRemoved)?;
            }
        }
        self.scene.effects = now;
        Ok(())
    }

    fn turn(
        &mut self,
        place: Place,
        laid: Laid,
        role: Option<Trigger>,
        part: Part,
    ) -> Result<(), Error> {
        let (bearer, effect, _) = place;
        let Some(hook) = role.and_then(|role| self.desk.inflictor(laid.by, role)) else {
            return Ok(());
        };
        let fell = self.digest.poses.get(&bearer).copied();
        let shown = self.view.unit(bearer).map(|unit| unit.pos).or(fell);
        let origins = if let Some(at) = shown {
            Origins {
                point: self.point(at),
                ..self.between(laid.caster, Some(bearer))
            }
        } else if let Some(last) = self.scene.last(bearer).map(|seen| seen.at) {
            // It is no longer there to be followed.
            let point = self.point(last);
            let place = point.map(Source::WorldPoint);
            Origins {
                caster: place,
                target: place,
                point,
            }
        } else {
            return Ok(());
        };
        let request = self.request(change(self.view.tick, bearer.index()), part, origins);
        let request = Request {
            key: Key {
                marker: effect.number(),
                ..request.key
            },
            ..request
        };
        self.desk.hooks.fire_at(self.engine, hook, request, origins)
    }
}
