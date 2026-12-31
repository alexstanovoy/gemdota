//! Translate disclosed gameplay and local interaction facts into VRR concepts.
//! The request retains its event-time audience. A concept cannot grant visibility.
use super::*;
use crate::{BookId, Choice, Query, Speaker, Subject};
use heatel::anim::{AnimEvent, EventData};
use std::borrow::Cow;

#[derive(Clone, Copy, Debug)]
pub struct Talker<'a> {
    pub book: BookId,
    pub speaker: Subject,
    /// Additional projected criteria such as targetclassname or equipment.
    pub facts: &'a [(&'a str, &'a str)],
    pub priority: u8,
    pub muted: bool,
}

#[derive(Clone, Copy, Debug)]
pub enum VoiceEvent<'a> {
    /// The match begins.
    GameStart,
    Spawn,
    Respawn,
    MoveOrder,
    AttackOrder,
    CastOrder {
        ability: &'a str,
        item: bool,
    },
    /// A cast refused because it is still cooling down, or for want of mana.
    NotReady,
    NoMana,
    AbilityCast {
        ability: &'a str,
        level: Option<u8>,
    },
    ItemUsed(&'a str),
    Purchase(&'a str),
    RuneActivated(&'a str),
    RuneBottled(&'a str),
    Kill,
    Death,
    LastHit,
    Deny,
    LevelUp {
        level: u8,
    },
    Pain,
    Victory,
    Defeat,
    Marker(&'a AnimEvent),
}

/// What is stated with a line: each fact and what it is. The first statement of a fact wins.
type Facts<'a> = Vec<(&'a str, Cow<'a, str>)>;

impl<'a> VoiceEvent<'a> {
    /// The concept of the stock rules that this raises, and what it states of itself. None for a
    /// marker of another kind.
    fn occasion(self) -> Result<Option<(&'a str, Facts<'a>)>, Error> {
        use VoiceEvent::*;
        let flag = |is: bool| Cow::from(if is { "1" } else { "0" });
        let number = |number: u8| Cow::from(number.to_string());
        let (concept, facts) = match self {
            GameStart => {
                let (fact, value) = crate::dialogue::GAME_START;
                ("TLK_DOTA_CUSTOM", vec![(fact, value.into())])
            }
            Spawn => ("TLK_DOTA_SPAWN", vec![]),
            Respawn => ("TLK_DOTA_RESPAWN", vec![]),
            MoveOrder => ("TLK_DOTA_MOVE", vec![]),
            AttackOrder => ("TLK_DOTA_ATTACK", vec![]),
            NotReady => ("TLK_DOTA_COOLDOWN", vec![]),
            NoMana => ("TLK_DOTA_NO_MANA", vec![]),
            CastOrder { ability, item } => {
                let facts = vec![("abilityname", ability.into()), ("isitem", flag(item))];
                ("TLK_DOTA_CAST_ORDER", facts)
            }
            AbilityCast { ability, level } => {
                let own = crate::criteria::of_cast(ability);
                let mut facts: Facts<'a> = own.map(|(fact, is)| (fact, is.into())).collect();
                facts.extend([("abilityname", ability.into()), ("isitem", flag(false))]);
                facts.extend(level.map(|level| ("abilitylevel", number(level))));
                ("TLK_DOTA_CAST_EXECUTE", facts)
            }
            ItemUsed(item) => {
                let facts = vec![("abilityname", item.into()), ("isitem", flag(true))];
                ("TLK_DOTA_CAST_EXECUTE", facts)
            }
            Purchase(item) => ("TLK_DOTA_PURCHASE", vec![("itemname", item.into())]),
            RuneActivated(kind) => ("TLK_DOTA_POWERUP", vec![("poweruptype", kind.into())]),
            RuneBottled(kind) => ("TLK_DOTA_BOTTLING", vec![("poweruptype", kind.into())]),
            Kill => ("TLK_DOTA_KILL", vec![]),
            Death => ("TLK_DOTA_DEATH", vec![]),
            LastHit => ("TLK_DOTA_LAST_HIT", vec![]),
            Deny => ("TLK_DOTA_DENY", vec![]),
            LevelUp { level } => ("TLK_DOTA_LEVELUP", vec![("level", number(level))]),
            Pain => ("TLK_DOTA_PAIN", vec![]),
            Victory => ("TLK_DOTA_VICTORY", vec![]),
            Defeat => ("TLK_DOTA_DEFEAT", vec![]),
            Marker(marker) => return marked(marker),
        };
        Ok(Some((concept, facts)))
    }
}

/// What a marker of an animation has its actor say.
fn marked(marker: &AnimEvent) -> Result<Option<(&str, Facts<'_>)>, Error> {
    let EventData::Speech { concept, criteria } = &marker.data else {
        return Ok(None);
    };
    if criteria.len() > 4096 {
        return Err(Error::WorkLimit);
    }
    let entries = criteria.split(',').filter(|s| !s.trim().is_empty());
    let facts = entries.map(|entry| {
        let (fact, value) = entry.split_once('=')?;
        Some((fact.trim(), value.trim().into()))
    });
    let facts: Option<Facts<'_>> = facts.collect();
    Ok(facts.map(|facts| (concept.as_str(), facts)))
}

impl AudioEngine {
    pub fn speak(
        &mut self,
        request: Request,
        talker: Talker<'_>,
        event: VoiceEvent<'_>,
    ) -> Result<Option<Choice>, Error> {
        if self.authorize(request)?.is_none() || talker.muted || talker.facts.len() > 256 {
            return Ok(None);
        }
        let mut emitters = self.view.emitters.iter();
        let actor = emitters.find(|(key, v)| key.subject == talker.speaker && !v.fogged);
        let Some((_, actor)) = actor else {
            return Ok(None);
        };
        let class = actor.class.clone();
        let Some((concept, mut stated)) = event.occasion()? else {
            return Ok(None);
        };
        if matches!(event, VoiceEvent::NotReady | VoiceEvent::NoMana) {
            let nagged = self.nag(talker.book, talker.speaker);
            stated.push(("nagtime", nagged.into()));
        }
        let mut criteria: Vec<(&str, &str)> = stated.iter().map(|(k, v)| (*k, &**v)).collect();
        if !class.is_empty() {
            criteria.push(("classname", &*class));
        }
        criteria.extend_from_slice(talker.facts);
        // The first statement of a fact wins, so a caller that knows better overrides this one.
        criteria.push((crate::dialogue::UNEQUIPPED, ""));
        // A pack holds only the lines that ask for what the cook expects to be stated here.
        let expected = |fact: &(&str, &str)| crate::dialogue::may_state(concept, fact.0);
        debug_assert!(criteria.iter().all(expected), "{concept}: {criteria:?}");
        self.respond_ranked(
            request,
            Query {
                book: talker.book,
                speaker: Speaker::Unit(talker.speaker),
                concept,
                facts: &criteria,
                muted: false,
                interrupt: false,
            },
            talker.priority,
        )
    }

    /// Seconds since the player last asked a speaker for what it cannot do. The rules answer by
    /// how soon that was, whether or not it had a word to say then.
    fn nag(&mut self, book: BookId, speaker: Subject) -> String {
        let speaker = (book, Speaker::Unit(speaker));
        let known = self.remembers(speaker);
        let history = known.then(|| self.dialogue.speakers.entry(speaker).or_default());
        let before = history.and_then(|history| history.nagged.replace(self.now));
        let rate = u64::from(SAMPLE_RATE);
        // The first time comes after any length of peace.
        before.map_or_else(
            || u32::MAX.to_string(),
            |before| {
                let since = self.now.0.saturating_sub(before.0);
                format!("{}.{:03}", since / rate, since % rate * 1000 / rate)
            },
        )
    }

    /// An explicit stop marker can retire only that sound on the very same
    /// projected binding. A later generation never matches the previous one.
    pub(crate) fn stop_marker(&mut self, request: Request, event: EventId) -> Result<(), Error> {
        let Some(source) = self.authorize(request)? else {
            return Ok(());
        };
        if self.logical(request.at) != request.at {
            return Err(Error::WrongBoundary);
        }
        let keys: BTreeSet<_> = self
            .active
            .iter()
            .map(|live| &live.job)
            .chain(self.pending.iter().map(|p| &p.job))
            .filter(|job| job.source == source && job.event == event)
            .map(|job| job.request.key)
            .collect();
        for key in keys {
            self.cancel(key, End::Cancelled)?;
        }
        Ok(())
    }
}
