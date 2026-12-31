//! What heroes say, by their own stock rules. The rules pick the line and the engine enforces
//! their cooldowns: a busy speaker finishes first, and an order inside the pause stays silent.
use super::{
    Part, Soundtrack, UnitSpeech, change,
    scene::{Digest, Seen, weapon},
};
use crate::api::{Fact, TickContext};
use crate::facts::CueSubject;
use alloc::{collections::BTreeMap, string::String, string::ToString, sync::Arc, vec::Vec};
use dotaoss_proto::{EntityId, EventKind, Inflictor, WorldView};
use gemdota_audio::{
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

/// How long after the horn every hero says a word (build 7029).
const BATTLE_CRY_MILLIS: i64 = 1500;

/// What the stock rules may ask of the moment a line belongs to, besides what happened in it. A
/// client leaves out what it was not told.
#[derive(Clone, Copy, Default)]
struct Moment {
    /// Whole seconds of game time.
    seconds: i64,
    /// Whom the line is about.
    target: Option<&'static str>,
    /// Whether the target of a cast is on the side of its caster.
    ally: Option<bool>,
    /// The ability or item that felled a hero.
    weapon: Option<&'static str>,
    first_blood: bool,
    /// How many heroes the speaker has just felled in quick succession.
    kills: Option<u32>,
    /// Whether a hero that falls will stand up again by itself.
    reincarnating: Option<bool>,
}

/// Books by who speaks them. They outlive an epoch, their numbers do not.
#[derive(Default)]
pub(super) struct Voices {
    library: BTreeMap<String, Vec<Arc<Book>>>,
    speakers: BTreeMap<String, Vec<BookId>>,
    /// Heroes that entered before their voice did, and on which game tick.
    greetings: BTreeMap<EntityId, i64>,
}

impl Voices {
    pub fn register(&mut self, engine: &mut AudioEngine) -> Result<(), Error> {
        self.speakers.clear();
        self.greetings.clear();
        for (speaker, books) in &self.library {
            let numbers = number(engine, books)?;
            self.speakers.insert(speaker.clone(), numbers);
        }
        Ok(())
    }

    /// The books a speaker talks from, none before its voice has arrived. The first that has a
    /// line for an occasion answers.
    pub fn books(&self, speaker: &str) -> &[BookId] {
        self.speakers.get(speaker).map_or(&[], Vec::as_slice)
    }
}

fn number(engine: &mut AudioEngine, books: &[Arc<Book>]) -> Result<Vec<BookId>, Error> {
    let books = books.iter().map(Arc::clone);
    books.map(|book| engine.register_book(book)).collect()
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
        let numbers = number(&mut self.engine, &bank.books)?;
        let Voices {
            library, speakers, ..
        } = &mut self.voices;
        library.insert(bank.speaker.clone(), bank.books.clone());
        speakers.insert(bank.speaker.clone(), numbers);
        Ok(())
    }

    /// The player's own unit answers an order it was just given, which may name another unit.
    pub fn acknowledge(
        &mut self,
        unit: EntityId,
        order: Order<'_>,
        target: Option<EntityId>,
    ) -> Result<bool, Error> {
        let target = target.and_then(|id| self.scene.last(id)?.name);
        self.reply(
            unit,
            target,
            match order {
                Order::Move => VoiceEvent::MoveOrder,
                Order::Attack => VoiceEvent::AttackOrder,
                Order::Cast { ability, item } => VoiceEvent::CastOrder { ability, item },
            },
        )
    }

    /// Something the player's own unit says to them alone.
    pub(super) fn reply(
        &mut self,
        unit: EntityId,
        target: Option<&'static str>,
        event: VoiceEvent<'_>,
    ) -> Result<bool, Error> {
        let Some(seat) = self.seat().filter(|_| self.speech == UnitSpeech::All) else {
            return Ok(false);
        };
        self.presses += 1;
        let request = Request {
            audience: Audience::Player(u16::from(seat.index())),
            ..self.local(self.presses, Part::Speech)
        };
        self.remark(request, unit, target, event)
    }

    /// What the player's hero says to the result of the match.
    pub(super) fn verdict(
        &mut self,
        hero: EntityId,
        occurrence: u64,
        event: VoiceEvent<'_>,
    ) -> Result<(), Error> {
        let request = self.local(occurrence, Part::Speech);
        self.remark(request, hero, None, event).map(drop)
    }

    /// Something `unit` says between two ticks, as the last one left it.
    fn remark(
        &mut self,
        request: Request,
        unit: EntityId,
        target: Option<&'static str>,
        event: VoiceEvent<'_>,
    ) -> Result<bool, Error> {
        let Some(speaker) = self.scene.last(unit).copied() else {
            return Ok(false);
        };
        let tick = self.scene.game_tick.unwrap_or(0);
        let moment = Moment {
            seconds: tick.div_euclid(i64::from(self.hz.get())),
            target,
            ..Moment::default()
        };
        let request = Request {
            source: Some(Source::Follow(Self::emitter(unit, 0))),
            ..request
        };
        self.say(request, unit, speaker, moment, event)
    }

    fn say(
        &mut self,
        request: Request,
        unit: EntityId,
        speaker: Seen,
        moment: Moment,
        event: VoiceEvent<'_>,
    ) -> Result<bool, Error> {
        let books = speaker.name.map_or(&[][..], |name| self.voices.books(name));
        if books.is_empty() || self.speech == UnitSpeech::Nothing {
            return Ok(false);
        }
        let seconds = moment.seconds.to_string();
        let (health, most) = speaker.health;
        let health = fraction(health, most);
        let truth = |is: bool| if is { "1" } else { "0" };
        let form = speaker.hero.and_then(|hero| self.scene.forms.of(hero));
        let kills = moment.kills.map(|kills| kills.to_string());
        // Some stock rules ask for this by one name, and some by the other.
        let side = moment
            .ally
            .map(|ally| if ally { ("1", "ally") } else { ("0", "enemy") });
        let facts = [
            Some(("gametime", seconds.as_str())),
            Some(("healthfrac", health.as_str())),
            Some(("firstblood", truth(moment.first_blood))),
            form.map(|(fact, _)| (fact, truth(speaker.transformed))),
            moment.reincarnating.map(|is| ("reincarnating", truth(is))),
            moment.target.map(|class| ("targetclassname", class)),
            side.map(|(ally, _)| ("isally", ally)),
            side.map(|(_, team)| ("targetrelativeteam", team)),
            moment.weapon.map(|weapon| ("abilityname", weapon)),
            kills.as_deref().map(|kills| ("multiplekillcount", kills)),
        ];
        let facts: Vec<(&str, &str)> = facts.into_iter().flatten().collect();
        for &book in books {
            let talker = Talker {
                book,
                speaker: Self::emitter(unit, 0).subject,
                facts: &facts,
                priority: 0,
                muted: false,
            };
            if self.engine.speak(request, talker, event)?.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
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
        for &hero in &digest.laid_down {
            self.lie_down(&stage, now, hero)?;
        }
        self.greet(&stage, now)?;
        if context.is_hero_demo() {
            // Stock calls for no cry in a custom game, which a demo is.
            return Ok(());
        }
        self.cry(&stage, now)
    }

    /// Every hero has a word to say as the match begins.
    fn cry(&mut self, stage: &Scene<'_>, now: i64) -> Result<(), Error> {
        let begin = BATTLE_CRY_MILLIS * i64::from(self.hz.get()) / 1000;
        let before = self.scene.game_tick.is_some_and(|before| before < begin);
        if !before || now < begin {
            return Ok(());
        }
        // A greeting goes by the number of its hero, and this by the number of no unit.
        let occurrence = change(stage.view.tick, u32::MAX);
        let moment = Moment {
            seconds: now.div_euclid(i64::from(self.hz.get())),
            ..Moment::default()
        };
        for unit in &stage.view.units {
            self.voice(stage, occurrence, unit.id, moment, VoiceEvent::GameStart)?;
        }
        Ok(())
    }

    fn greet(&mut self, stage: &Scene<'_>, now: i64) -> Result<(), Error> {
        let patience = i64::from(self.hz.get()) * GREETING_SECONDS;
        let greetings = core::mem::take(&mut self.voices.greetings);
        for (unit, since) in greetings {
            let name = self.scene.seen(stage.view, unit).and_then(|seen| seen.name);
            if name.is_some_and(|name| !self.voices.books(name).is_empty()) {
                let occurrence = change(stage.view.tick, unit.index());
                let moment = Moment {
                    seconds: now.div_euclid(i64::from(self.hz.get())),
                    ..Moment::default()
                };
                self.voice(stage, occurrence, unit, moment, VoiceEvent::Spawn)?;
            } else if now - since < patience {
                self.voices.greetings.insert(unit, since);
            }
        }
        Ok(())
    }

    fn line(&mut self, stage: &Scene<'_>, fact: &Fact<'_>) -> Result<(), Error> {
        use VoiceEvent as V;
        let id = fact.occurrence().id();
        let sub = CueSubject::of(fact.event(), stage.view);
        let now = Moment {
            seconds: seconds(fact),
            ..Moment::default()
        };
        match fact.event() {
            EventKind::Died {
                credited_hero,
                denied,
                ..
            } => sub.on.map_or(Ok(()), |unit| {
                if stage.digest.heroes.contains_key(&unit) {
                    return self.fall(stage, id, now, unit, credited_hero.as_deref().copied());
                }
                let Some(killer) = sub.by else {
                    return Ok(());
                };
                if *denied {
                    self.voice(stage, id, killer, now, V::Deny)
                } else if stage.digest.rewarded.contains(&unit) {
                    self.voice(stage, id, killer, now, V::LastHit)
                } else {
                    Ok(())
                }
            }),
            EventKind::UnitRespawned { .. } => sub
                .on
                .map_or(Ok(()), |u| self.voice(stage, id, u, now, V::Respawn)),
            EventKind::LevelUp { level, .. } => sub.on.map_or(Ok(()), |u| {
                self.voice(stage, id, u, now, V::LevelUp { level: *level })
            }),
            EventKind::AbilityCast { .. } | EventKind::ItemUsed { .. } => {
                let Some((caster, of)) = sub.by.zip(sub.of) else {
                    return Ok(());
                };
                used(of, sub.level).map_or(Ok(()), |event| {
                    let moment = self.cast(stage, now, caster, sub.on);
                    self.voice(stage, id, caster, moment, event)
                })
            }
            EventKind::RuneActivated { kind, .. } => sub.by.map_or(Ok(()), |u| {
                self.voice(stage, id, u, now, V::RuneActivated(kind.dota_constant()))
            }),
            EventKind::RuneBottled { kind, .. } => sub.by.map_or(Ok(()), |u| {
                self.voice(stage, id, u, now, V::RuneBottled(kind.dota_constant()))
            }),
            EventKind::Damaged { amount, .. } if *amount > 0 => sub
                .on
                .filter(|t| !stage.digest.fallen.contains(t) && !stage.digest.laid_down.contains(t))
                .map_or(Ok(()), |t| self.voice(stage, id, t, now, V::Pain)),
            EventKind::ItemBought { slot, .. } if Some(*slot) == self.seat() => {
                let Some((hero, Inflictor::Item(item))) = sub.by.zip(sub.of) else {
                    return Ok(());
                };
                let Some(def) = dotaoss_core::item_def(item) else {
                    return Ok(());
                };
                self.voice(stage, id, hero, now, V::Purchase(def.key))
            }
            _ => Ok(()),
        }
    }

    /// The last words of a hero, and what the one who is credited has to say of it.
    fn fall(
        &mut self,
        stage: &Scene<'_>,
        occurrence: u64,
        now: Moment,
        fallen: EntityId,
        by: Option<EntityId>,
    ) -> Result<(), Error> {
        let fatal = Moment {
            target: self.about(stage, by),
            weapon: stage.weapon(fallen),
            ..now
        };
        // The server tells of no death that will be undone.
        let last_words = Moment {
            reincarnating: Some(false),
            ..fatal
        };
        self.voice(stage, occurrence, fallen, last_words, VoiceEvent::Death)?;
        let Some(killer) = by else {
            return Ok(());
        };
        let kills: u32 = stage.view.players.iter().map(|p| u32::from(p.kills)).sum();
        let seat = self.scene.seat_of(stage.view, killer);
        let felled = Moment {
            target: self.about(stage, Some(fallen)),
            first_blood: kills == 1,
            kills: seat.and_then(|(slot, _)| self.engine.quick_kills(u16::from(slot.index()))),
            ..fatal
        };
        self.voice(stage, occurrence, killer, felled, VoiceEvent::Kill)
    }

    /// What a hero has to say as it falls and will stand up again by itself.
    fn lie_down(&mut self, stage: &Scene<'_>, now: i64, hero: EntityId) -> Result<(), Error> {
        let moment = Moment {
            seconds: now.div_euclid(i64::from(self.hz.get())),
            weapon: stage.weapon(hero),
            reincarnating: Some(true),
            ..Moment::default()
        };
        let occurrence = change(stage.view.tick, hero.index());
        self.voice(stage, occurrence, hero, moment, VoiceEvent::Death)
    }

    /// The moment of a spell or an item, which may be cast on a unit.
    fn cast(
        &self,
        stage: &Scene<'_>,
        now: Moment,
        caster: EntityId,
        target: Option<EntityId>,
    ) -> Moment {
        let side = |unit| Some(self.scene.seen(stage.view, unit)?.team);
        let sides = side(caster).zip(target.and_then(side));
        Moment {
            target: self.about(stage, target),
            ally: sides.map(|(caster, target)| caster == target),
            ..now
        }
    }

    /// The class of a unit the viewer has seen, for a line about it.
    fn about(&self, stage: &Scene<'_>, unit: Option<EntityId>) -> Option<&'static str> {
        self.scene.seen(stage.view, unit?)?.name
    }

    /// One line of `unit`, if it has a voice here and is in sight.
    fn voice(
        &mut self,
        stage: &Scene<'_>,
        occurrence: u64,
        unit: EntityId,
        moment: Moment,
        event: VoiceEvent<'_>,
    ) -> Result<(), Error> {
        let speaker = self.scene.seen(stage.view, unit);
        let Some(speaker) = speaker.filter(|s| s.hero.is_some() && !s.illusion) else {
            return Ok(());
        };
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
        self.say(request, unit, speaker, moment, event).map(drop)
    }
}

/// A spell that is cast, or an item that is used.
fn used(of: Inflictor, level: Option<u8>) -> Option<VoiceEvent<'static>> {
    match of {
        Inflictor::Ability(id) => {
            let ability = dotaoss_core::ability_def(id)?.key;
            Some(VoiceEvent::AbilityCast { ability, level })
        }
        Inflictor::Item(id) => Some(VoiceEvent::ItemUsed(dotaoss_core::item_def(id)?.key)),
        Inflictor::MapRule(_) => None,
    }
}

struct Scene<'a> {
    view: &'a WorldView,
    digest: &'a Digest,
    base: Request,
    attachment: u16,
}

impl Scene<'_> {
    /// The ability or the item that dealt the last blow of this tick to a unit.
    fn weapon(&self, struck: EntityId) -> Option<&'static str> {
        self.digest
            .blows
            .get(&struck)
            .copied()
            .flatten()
            .and_then(weapon)
    }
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
