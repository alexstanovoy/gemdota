//! What the feed tells of besides kills, from the facts of each tick and from what changed since the
//! one before it.
use super::{
    CHAT_HISTORY, KILL_FEED_HISTORY, KillParty, KillPartyKind, LobbyView, resolve_hero_party,
    seat_name,
};
use crate::api::{Instant, TickContext};
use alloc::{
    collections::{BTreeMap, VecDeque},
    vec::Vec,
};
use dotaoss_core::BANNER_WARDS;
use dotaoss_proto::{
    EntityId, EventKind, HeroId, ItemId, ObjectiveKind, PauseView, RuneKind, SlotId, Team,
    UnitKind, WorldView,
};

/// What became of a rune.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuneFate {
    Activated,
    Bottled,
    Denied,
}

/// What became of the Aegis that Roshan left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AegisFate {
    /// By the side that felled Roshan.
    Taken,
    /// By the other side.
    Snatched,
    Denied,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum News {
    /// The structures of a side are fortified.
    Glyph(Team),
    Scan(Team),
    BoughtBack(KillParty),
    Paused(KillParty),
    Rune {
        by: KillParty,
        kind: RuneKind,
        fate: RuneFate,
        /// What a Bounty Rune paid each hero of the side.
        gold: Option<u32>,
    },
    /// A Shrine of Wisdom gave each hero that much experience.
    Wisdom {
        by: KillParty,
        experience: i32,
    },
    Aegis {
        by: KillParty,
        fate: AegisFate,
    },
    TormentorFell(Team),
    /// Roshan roared under the blows of a side.
    RoshanRoared(Team),
    BannerPlanted(Team),
    /// The courier of a side is back.
    CourierBack(Team),
    OutpostCaptured(Team),
    /// Something fell to its own side, or by itself where nobody is told.
    Denied {
        by: Option<KillParty>,
        fallen: KillParty,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewsRecord {
    pub at: Instant,
    pub news: News,
}

/// Who plays and who has been seen to play, to put a name to a hero that is out of sight.
#[derive(Clone, Copy)]
pub(super) struct Players<'a> {
    pub view: Option<&'a WorldView>,
    pub lobby: LobbyView<'a>,
    pub known: &'a BTreeMap<SlotId, (EntityId, HeroId, Team)>,
}

impl Players<'_> {
    fn by_hero(self, hero: EntityId) -> Option<KillParty> {
        resolve_hero_party(hero, self.view, self.lobby, self.known)
    }

    fn by_seat(self, slot: SlotId) -> Option<KillParty> {
        let mut playing = self.view.iter().flat_map(|view| &view.players);
        let playing = playing.find(|player| player.slot == slot);
        let known = || self.known.get(&slot).map(|&(_, hero, team)| (hero, team));
        let (hero, team) = playing
            .map(|player| (player.hero, player.team))
            .or_else(known)?;
        Some(KillParty {
            seat: Some(slot),
            hero: Some(hero),
            kind: KillPartyKind::Hero {
                name: seat_name(self.lobby, slot),
            },
            team: Some(team),
        })
    }
}

/// The news of a match and what tells the next of them from what is known already.
#[derive(Debug, Default)]
pub(super) struct NewsDesk {
    told: VecDeque<NewsRecord>,
    /// Those that the chat tells, which keeps more of them than the feed.
    deeds: VecDeque<NewsRecord>,
    /// How long each Glyph lasted still, how many Scans were looking and whose courier was dead on
    /// the tick before. None ahead of the first tick, which may show what began long before it.
    glyphs: Option<BTreeMap<Team, u32>>,
    scans: BTreeMap<Team, usize>,
    fallen_couriers: Vec<SlotId>,
    /// The side that felled the last Roshan.
    roshan_fell_to: Option<Team>,
    is_paused: bool,
}

impl NewsDesk {
    pub fn told(&self) -> &VecDeque<NewsRecord> {
        &self.told
    }

    pub fn deeds(&self) -> &VecDeque<NewsRecord> {
        &self.deeds
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn read(
        &mut self,
        at: Instant,
        context: &TickContext<'_>,
        lobby: LobbyView<'_>,
        known: &BTreeMap<SlotId, (EntityId, HeroId, Team)>,
    ) {
        let view = context.view();
        let players = Players { view, lobby, known };
        let mut news: Vec<_> = view.map_or_else(Vec::new, |view| self.compare(view));
        for fact in context.facts() {
            if let EventKind::BossFell {
                objective: ObjectiveKind::Roshan,
                team,
                ..
            } = fact.event()
            {
                self.roshan_fell_to = *team;
            }
            news.extend(self.news_of(fact.event(), players, context));
        }
        for news in news {
            self.tell(at, news);
        }
    }

    /// Tells who stopped the match, once for each pause.
    pub fn watch_pause(&mut self, at: Instant, pause: Option<PauseView>, players: Players<'_>) {
        let began = pause.is_some() && !self.is_paused;
        self.is_paused = pause.is_some();
        let by = pause.filter(|_| began).and_then(|pause| pause.paused_by);
        if let Some(by) = by.and_then(|slot| players.by_seat(slot)) {
            self.tell(at, News::Paused(by));
        }
    }

    fn tell(&mut self, at: Instant, news: News) {
        let is_paused = matches!(news, News::Paused(_));
        let record = NewsRecord { at, news };
        if is_paused || matches!(record.news, News::BoughtBack(_)) {
            keep(&mut self.deeds, CHAT_HISTORY, record.clone());
        }
        if !is_paused {
            keep(&mut self.told, KILL_FEED_HISTORY, record);
        }
    }

    /// What no fact tells and only shows in the state of the match.
    fn compare(&mut self, view: &WorldView) -> Vec<News> {
        let is_first = self.glyphs.is_none();
        let mut news = Vec::new();
        let glyphs = view.glyphs.iter();
        let glyphs = glyphs.map(|glyph| (glyph.team, glyph.active_for.count()));
        let glyphs = self.glyphs.replace(glyphs.collect()).unwrap_or_default();
        // A second charge may be used on the very tick on which the first runs out.
        news.extend(view.glyphs.iter().filter_map(|glyph| {
            let before = glyphs.get(&glyph.team).copied().unwrap_or(0);
            (glyph.active_for.count() > before).then_some(News::Glyph(glyph.team))
        }));
        for scan in &view.scans {
            let looking = scan.radars.len();
            let before = self.scans.insert(scan.team, looking).unwrap_or(0);
            news.extend((looking > before).then_some(News::Scan(scan.team)));
        }
        let couriers = view.players.iter().filter_map(|player| {
            let own = player.own.as_ref()?;
            Some((player, own.courier_respawn_left.is_some()))
        });
        let (fallen, alive): (Vec<_>, Vec<_>) = couriers.partition(|&(_, is_dead)| is_dead);
        let back = alive.iter().map(|(player, _)| player);
        let back = back.filter(|player| self.fallen_couriers.contains(&player.slot));
        news.extend(back.map(|player| News::CourierBack(player.team)));
        self.fallen_couriers = fallen.iter().map(|(player, _)| player.slot).collect();
        if is_first {
            news.clear();
        }
        news
    }

    fn news_of(
        &self,
        event: &EventKind,
        players: Players<'_>,
        context: &TickContext<'_>,
    ) -> Option<News> {
        Some(match event {
            EventKind::BoughtBack { slot } => News::BoughtBack(players.by_seat(*slot)?),
            EventKind::RuneActivated {
                unit, kind, gold, ..
            } => News::Rune {
                by: players.by_hero(*unit)?,
                kind: *kind,
                fate: RuneFate::Activated,
                gold: gold.and_then(|gold| u32::try_from(gold).ok()),
            },
            EventKind::RuneBottled { unit, kind } => News::Rune {
                by: players.by_hero(*unit)?,
                kind: *kind,
                fate: RuneFate::Bottled,
                gold: None,
            },
            EventKind::RuneDenied { unit, kind, .. } => News::Rune {
                by: players.by_hero(*unit)?,
                kind: *kind,
                fate: RuneFate::Denied,
                gold: None,
            },
            EventKind::ShrineActivated { xp, by, .. } => News::Wisdom {
                by: players.by_hero((*by)?)?,
                experience: *xp,
            },
            EventKind::ItemTaken { item, by, team } if *item == ItemId::AEGIS => News::Aegis {
                by: players.by_seat(*by)?,
                fate: match self.roshan_fell_to {
                    Some(side) if side != *team => AegisFate::Snatched,
                    _ => AegisFate::Taken,
                },
            },
            EventKind::ItemDestroyed { item, by, .. } if *item == ItemId::AEGIS => News::Aegis {
                by: players.by_seat((*by)?)?,
                fate: AegisFate::Denied,
            },
            EventKind::BossFell {
                objective: ObjectiveKind::Tormentor,
                team: Some(team),
                ..
            } => News::TormentorFell(*team),
            EventKind::BossRoared {
                objective: ObjectiveKind::Roshan,
                team,
            } => News::RoshanRoared(*team),
            EventKind::ItemPlaced { item, team, .. } if is_banner(*item) => {
                News::BannerPlanted(*team)
            }
            EventKind::Captured { team, .. } => News::OutpostCaptured(*team),
            EventKind::Died {
                unit,
                killer,
                denied: true,
                ..
            } => denial(*unit, *killer, players, context)?,
            _ => return None,
        })
    }
}

/// Whether it is the banner of Roshan. Only of that the feed tells where it is put.
fn is_banner(item: ItemId) -> bool {
    BANNER_WARDS
        .iter()
        .any(|banner| banner.source_item() == item)
}

/// Adds a record, and forgets the oldest where there are so many.
fn keep(records: &mut VecDeque<NewsRecord>, most: usize, record: NewsRecord) {
    if records.len() == most {
        records.pop_front();
    }
    records.push_back(record);
}

fn denial(
    unit: EntityId,
    killer: Option<EntityId>,
    players: Players<'_>,
    context: &TickContext<'_>,
) -> Option<News> {
    let killer = killer.filter(|&killer| killer != unit);
    Some(News::Denied {
        by: killer.and_then(|killer| players.by_hero(killer)),
        fallen: players
            .by_hero(unit)
            .or_else(|| fallen_tower(unit, context))?,
    })
}

/// A tower is off the map by the end of the tick on which it falls, so what tells of its fall tells
/// whose it was too.
fn fallen_tower(unit: EntityId, context: &TickContext<'_>) -> Option<KillParty> {
    context.facts().find_map(|fact| match *fact.event() {
        EventKind::StructureDestroyed {
            unit: fallen,
            team,
            kind: UnitKind::Tower,
            tier,
            ..
        } if fallen == unit => Some(KillParty {
            seat: None,
            hero: None,
            kind: KillPartyKind::Tower { team, tier },
            team: Some(team),
        }),
        _ => None,
    })
}
