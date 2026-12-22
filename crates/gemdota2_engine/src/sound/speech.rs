//! What heroes say, by their own stock rules. The rules pick the line and the engine enforces
//! their cooldowns: a busy speaker finishes first, and an order inside the pause stays silent.
use super::{
    Part, Soundtrack, change,
    scene::{Digest, rewarded},
};
use crate::api::{Fact, TickContext};
use alloc::{collections::BTreeMap, string::String, string::ToString, sync::Arc, vec::Vec};
use dotaoss_proto::{EntityId, EventKind, RuneKind, WorldView};
use gemdota2_audio::{
    Audience, AudioEngine, Book, BookId, Error, Key, Request, Source, Talker, VoiceBank, VoiceEvent,
};

/// Orders and purchases are spoken to the player who gave them. The rest is said to the world.
#[derive(Clone, Copy, Debug)]
pub enum Order<'a> {
    Move,
    Attack,
    Cast { ability: &'a str, item: bool },
}

/// A hero whose voice is still on its way greets the world this long after entering it.
const GREETING_SECONDS: i64 = 10;

/// Books by the unit class that speaks them. They outlive an epoch, their numbers do not.
#[derive(Default)]
pub(super) struct Voices {
    library: BTreeMap<String, Vec<Arc<Book>>>,
    speakers: BTreeMap<String, BookId>,
    pub announcer: Vec<BookId>,
    /// Heroes that entered before their voice did, and on which game tick.
    greetings: BTreeMap<EntityId, i64>,
}

impl Voices {
    pub fn register(&mut self, engine: &mut AudioEngine) -> Result<(), Error> {
        self.speakers.clear();
        self.announcer.clear();
        self.greetings.clear();
        for (speaker, books) in &self.library {
            // Only the announcer has several books. It speaks from the first that answers.
            for book in books {
                let id = engine.register_book(Arc::clone(book))?;
                if books.len() == 1 {
                    self.speakers.insert(speaker.clone(), id);
                } else {
                    self.announcer.push(id);
                }
            }
        }
        Ok(())
    }
}

impl Soundtrack {
    /// Whether this speaker's bank has joined.
    #[must_use]
    pub fn has_voice(&self, speaker: &str) -> bool {
        self.voices.library.contains_key(speaker)
    }

    /// Join one speaker's bank to the catalogue in use. Nothing already sounding moves.
    pub fn add_voice(&mut self, bank: &VoiceBank) -> Result<(), Error> {
        if self.has_voice(&bank.speaker) {
            return Ok(());
        }
        let catalog = self
            .catalog
            .with_voice(bank)
            .map_err(|_| Error::UnknownAsset)?;
        self.catalog = Arc::new(catalog);
        self.engine.extend_catalog(Arc::clone(&self.catalog))?;
        self.voices
            .library
            .insert(bank.speaker.clone(), bank.books.clone());
        let several = bank.books.len() > 1;
        for book in &bank.books {
            let id = self.engine.register_book(Arc::clone(book))?;
            if several {
                self.voices.announcer.push(id);
            } else {
                self.voices.speakers.insert(bank.speaker.clone(), id);
            }
        }
        Ok(())
    }

    /// The player's own unit answers an order it was just given.
    pub fn acknowledge(&mut self, unit: EntityId, order: Order<'_>) -> Result<bool, Error> {
        self.reply(
            unit,
            match order {
                Order::Move => VoiceEvent::MoveOrder,
                Order::Attack => VoiceEvent::AttackOrder,
                Order::Cast { ability, item } => VoiceEvent::CastOrder { ability, item },
            },
        )
    }

    /// Something the player's own unit says to them alone.
    pub(super) fn reply(&mut self, unit: EntityId, event: VoiceEvent<'_>) -> Result<bool, Error> {
        let Some(name) = self.scene.units.get(&unit).and_then(|seen| seen.name) else {
            return Ok(false);
        };
        let Some(seat) = self.seat() else {
            return Ok(false);
        };
        self.presses += 1;
        let request = Request {
            audience: Audience::Player(u16::from(seat.0)),
            source: Some(Source::Follow(Self::emitter(unit, 0))),
            ..self.local(self.presses, Part::Speech)
        };
        self.say(request, unit, name, &[], event)
    }

    fn say(
        &mut self,
        request: Request,
        unit: EntityId,
        name: &str,
        facts: &[(&str, &str)],
        event: VoiceEvent<'_>,
    ) -> Result<bool, Error> {
        let Some(&book) = self.voices.speakers.get(name) else {
            return Ok(false);
        };
        let talker = Talker {
            book,
            speaker: Self::emitter(unit, 0).subject,
            facts,
            priority: 0,
            muted: false,
        };
        Ok(self.engine.speak(request, talker, event)?.is_some())
    }

    /// Lines the tick's facts give every hero the viewer can see.
    pub(super) fn speak(
        &mut self,
        context: &TickContext<'_>,
        view: &WorldView,
        digest: &Digest,
        base: Request,
        attachment: u16,
    ) -> Result<(), Error> {
        let stage = Scene {
            view,
            digest,
            base,
            attachment,
        };
        let now = context.game_tick().unwrap_or(0);
        // A recording opens a few ticks in, after its heroes were told to have entered.
        let opening = self.scene.game_tick.is_none() && view.tick.index() < self.hz.get();
        if opening {
            let heroes = view.units.iter();
            let heroes = heroes.filter(|unit| unit.hero.is_some() && !unit.is_illusion);
            let entered = heroes.map(|unit| (unit.id, now));
            self.voices.greetings.extend(entered);
        }
        for fact in context.facts() {
            if let EventKind::UnitSpawned {
                unit,
                hero: Some(_),
                inflictor: None,
                ..
            } = fact.event()
            {
                self.voices.greetings.insert(*unit, now);
            }
            self.line(&stage, &fact)?;
        }
        self.greet(&stage, now)
    }

    fn greet(&mut self, stage: &Scene<'_>, now: i64) -> Result<(), Error> {
        let patience = i64::from(self.hz.get()) * GREETING_SECONDS;
        let greetings = core::mem::take(&mut self.voices.greetings);
        for (unit, since) in greetings {
            let name = self.scene.seen(stage.view, unit).and_then(|seen| seen.name);
            if name.is_some_and(|name| self.voices.speakers.contains_key(name)) {
                let moment = change(stage.view.tick, unit.index());
                let at = (moment, now.div_euclid(i64::from(self.hz.get())));
                self.voice(stage, at, unit, None, VoiceEvent::Spawn)?;
            } else if now - since < patience {
                self.voices.greetings.insert(unit, since);
            }
        }
        Ok(())
    }

    fn line(&mut self, stage: &Scene<'_>, fact: &Fact<'_>) -> Result<(), Error> {
        use VoiceEvent as V;
        let moment = (fact.occurrence().id(), seconds(fact));
        match fact.event() {
            EventKind::Died {
                unit,
                credited_hero,
                killer,
                denied,
                awards,
                bounty_gross,
                ..
            } => {
                let fallen = self.scene.seen(stage.view, *unit);
                if fallen.is_some_and(|seen| seen.hero && !seen.illusion) {
                    self.voice(stage, moment, *unit, None, V::Death)?;
                    if let Some(killer) = credited_hero.as_deref() {
                        self.voice(stage, moment, *killer, Some(*unit), V::Kill)?;
                    }
                    return Ok(());
                }
                let Some(killer) = *killer else {
                    return Ok(());
                };
                let awards = awards.as_deref().map(Vec::as_slice);
                if *denied {
                    self.voice(stage, moment, killer, Some(*unit), V::Deny)
                } else if rewarded(awards, *bounty_gross) {
                    self.voice(stage, moment, killer, Some(*unit), V::LastHit)
                } else {
                    Ok(())
                }
            }
            EventKind::UnitRespawned { unit, .. } => {
                self.voice(stage, moment, *unit, None, V::Respawn)
            }
            EventKind::LevelUp { unit, .. } => self.voice(stage, moment, *unit, None, V::LevelUp),
            EventKind::AbilityCast {
                caster,
                ability,
                target,
                level,
                ..
            } => {
                let Some(def) = dotaoss_core::ability_def(*ability) else {
                    return Ok(());
                };
                let event = V::AbilityCast {
                    ability: def.key,
                    level: *level,
                };
                self.voice(stage, moment, *caster, target.as_deref().copied(), event)
            }
            EventKind::ItemUsed {
                caster: Some(caster),
                item,
                target,
                ..
            } => {
                let Some(def) = dotaoss_core::item_def(*item) else {
                    return Ok(());
                };
                self.voice(stage, moment, *caster, *target, V::ItemUsed(def.key))
            }
            EventKind::RuneActivated { unit, kind, .. } => self.voice(
                stage,
                moment,
                *unit,
                None,
                V::RuneActivated(power_up(*kind)),
            ),
            EventKind::RuneBottled { unit, kind } => {
                self.voice(stage, moment, *unit, None, V::RuneBottled(power_up(*kind)))
            }
            EventKind::Damaged { target, amount, .. }
                if *amount > 0 && !stage.digest.fallen.contains(target) =>
            {
                self.voice(stage, moment, *target, None, V::Pain)
            }
            EventKind::ItemBought { slot, item } if Some(*slot) == self.seat() => {
                let hero = stage.view.player(*slot).and_then(|p| p.unit);
                let (Some(hero), Some(def)) = (hero, dotaoss_core::item_def(*item)) else {
                    return Ok(());
                };
                self.voice(stage, moment, hero, None, V::Purchase(def.key))
            }
            _ => Ok(()),
        }
    }

    /// One line of `unit`, if it has a voice here and is in sight.
    fn voice(
        &mut self,
        stage: &Scene<'_>,
        (occurrence, seconds): (u64, i64),
        unit: EntityId,
        target: Option<EntityId>,
        event: VoiceEvent<'_>,
    ) -> Result<(), Error> {
        let Some(speaker) = self.scene.seen(stage.view, unit) else {
            return Ok(());
        };
        let Some(name) = speaker.name.filter(|_| speaker.hero && !speaker.illusion) else {
            return Ok(());
        };
        if !self.voices.speakers.contains_key(name) {
            return Ok(());
        }
        let class = target
            .and_then(|id| self.scene.seen(stage.view, id))
            .and_then(|seen| seen.name);
        let kills: u32 = stage.view.players.iter().map(|p| u32::from(p.kills)).sum();
        let first = matches!(event, VoiceEvent::Kill) && kills == 1;
        let seconds = seconds.to_string();
        let health = stage.view.unit(unit).map(|u| fraction(u.hp, u.max_hp));
        let mut facts: Vec<(&str, &str)> = Vec::with_capacity(4);
        facts.push(("firstblood", if first { "1" } else { "0" }));
        facts.push(("gametime", &seconds));
        facts.extend(class.map(|class| ("targetclassname", class)));
        // Exact health is on every unit in view, for either side.
        facts.extend(health.as_deref().map(|health| ("healthfrac", health)));
        // A fallen hero has left the view. Its last words come from where it was seen to fall.
        // One fact may make two heroes speak, so the speaker is part of the key.
        let request = Request {
            key: Key {
                occurrence,
                role: Part::Speech as u16,
                marker: unit.index() as u16,
                ..Key::default()
            },
            source: Some(Source::Follow(Self::emitter(unit, stage.attachment))),
            ..stage.base
        };
        self.say(request, unit, name, &facts, event).map(drop)
    }

    /// What the player's hero says to the result of the match.
    pub(super) fn verdict(
        &mut self,
        hero: EntityId,
        occurrence: u64,
        event: VoiceEvent<'_>,
    ) -> Result<(), Error> {
        let Some(name) = self.scene.units.get(&hero).and_then(|seen| seen.name) else {
            return Ok(());
        };
        let request = Request {
            source: Some(Source::Follow(Self::emitter(hero, 0))),
            ..self.local(occurrence, Part::Speech)
        };
        self.say(request, hero, name, &[], event).map(drop)
    }
}

struct Scene<'a> {
    view: &'a WorldView,
    digest: &'a Digest,
    base: Request,
    attachment: u16,
}

/// Whole seconds of game time at a fact.
fn seconds(fact: &Fact<'_>) -> i64 {
    let micros = fact.game_time().map_or(0, |at| at.micros());
    micros.div_euclid(1_000_000)
}

/// A share of the whole as the decimal the rules compare with.
fn fraction(part: i32, whole: i32) -> String {
    let thousandths = i64::from(part.max(0)) * 1000 / i64::from(whole.max(1));
    alloc::format!("{}.{:03}", thousandths / 1000, thousandths % 1000)
}

/// The value the stock rules know a rune by.
fn power_up(kind: RuneKind) -> &'static str {
    match kind {
        RuneKind::Water => "DOTA_RUNE_WATER",
        RuneKind::Bounty => "DOTA_RUNE_BOUNTY",
        RuneKind::Haste => "DOTA_RUNE_HASTE",
        RuneKind::AmplifyDamage => "DOTA_RUNE_DOUBLEDAMAGE",
        RuneKind::Arcane => "DOTA_RUNE_ARCANE",
        RuneKind::Regeneration => "DOTA_RUNE_REGENERATION",
        RuneKind::Illusion => "DOTA_RUNE_ILLUSION",
        RuneKind::Invisibility => "DOTA_RUNE_INVISIBILITY",
        RuneKind::Shield => "DOTA_RUNE_SHIELD",
    }
}
