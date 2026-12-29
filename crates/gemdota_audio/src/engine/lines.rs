//! Translate disclosed gameplay and local interaction facts into VRR concepts.
//! The request retains its event-time audience. A concept cannot grant visibility.
use super::*;
use crate::{BookId, Choice, Query, Speaker, Subject};
use heatel::anim::{AnimEvent, EventData};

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
    LevelUp,
    Pain,
    Victory,
    Defeat,
    Marker(&'a AnimEvent),
}

impl AudioEngine {
    pub fn speak(
        &mut self,
        request: Request,
        talker: Talker<'_>,
        event: VoiceEvent<'_>,
    ) -> Result<Option<Choice>, Error> {
        use VoiceEvent::*;
        if self.authorize(request)?.is_none() || talker.muted || talker.facts.len() > 256 {
            return Ok(None);
        }
        let Some(actor) = self
            .view
            .emitters
            .iter()
            .find(|(key, v)| key.subject == talker.speaker && !v.fogged)
            .map(|(_, v)| v)
        else {
            return Ok(None);
        };
        let class = actor.class.clone();
        let mut criteria = Vec::new();
        let (level, nagged);
        let concept = match event {
            GameStart => {
                criteria.push(crate::dialogue::GAME_START);
                "TLK_DOTA_CUSTOM"
            }
            Spawn => "TLK_DOTA_SPAWN",
            Respawn => "TLK_DOTA_RESPAWN",
            MoveOrder => "TLK_DOTA_MOVE",
            AttackOrder => "TLK_DOTA_ATTACK",
            NotReady | NoMana => {
                nagged = self.nag(talker.book, talker.speaker);
                criteria.push(("nagtime", nagged.as_str()));
                match event {
                    NotReady => "TLK_DOTA_COOLDOWN",
                    _ => "TLK_DOTA_NO_MANA",
                }
            }
            CastOrder { ability, item } => {
                criteria.extend([
                    ("abilityname", ability),
                    ("isitem", if item { "1" } else { "0" }),
                ]);
                "TLK_DOTA_CAST_ORDER"
            }
            AbilityCast {
                ability,
                level: rank,
            } => {
                criteria.extend([("abilityname", ability), ("isitem", "0")]);
                if let Some(rank) = rank {
                    level = rank.to_string();
                    criteria.push(("abilitylevel", level.as_str()));
                }
                "TLK_DOTA_CAST_EXECUTE"
            }
            ItemUsed(item) => {
                criteria.extend([("abilityname", item), ("isitem", "1")]);
                "TLK_DOTA_CAST_EXECUTE"
            }
            Purchase(item) => {
                criteria.push(("itemname", item));
                "TLK_DOTA_PURCHASE"
            }
            RuneActivated(kind) => {
                criteria.push(("poweruptype", kind));
                "TLK_DOTA_POWERUP"
            }
            RuneBottled(kind) => {
                criteria.push(("poweruptype", kind));
                "TLK_DOTA_BOTTLING"
            }
            Kill => "TLK_DOTA_KILL",
            Death => "TLK_DOTA_DEATH",
            LastHit => "TLK_DOTA_LAST_HIT",
            Deny => "TLK_DOTA_DENY",
            LevelUp => "TLK_DOTA_LEVELUP",
            Pain => "TLK_DOTA_PAIN",
            Victory => "TLK_DOTA_VICTORY",
            Defeat => "TLK_DOTA_DEFEAT",
            Marker(marker) => {
                let EventData::Speech {
                    concept,
                    criteria: conditions,
                } = &marker.data
                else {
                    return Ok(None);
                };
                if conditions.len() > 4096 {
                    return Err(Error::WorkLimit);
                }
                for entry in conditions.split(',').filter(|s| !s.trim().is_empty()) {
                    let Some((key, value)) = entry.split_once('=') else {
                        return Ok(None);
                    };
                    criteria.push((key.trim(), value.trim()));
                }
                concept
            }
        };
        if !class.is_empty() {
            criteria.push(("classname", &*class));
        }
        criteria.extend_from_slice(talker.facts);
        // The first statement of a fact wins, so a caller that knows better overrides this one.
        criteria.push((crate::dialogue::UNEQUIPPED, ""));
        // A pack holds only the lines that ask for what the cook expects to be stated here.
        let expected = |fact: &(&str, &str)| crate::dialogue::states(concept, fact.0);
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
