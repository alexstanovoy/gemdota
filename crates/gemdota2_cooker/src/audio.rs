//! Everything a pack can play. One bank holds what any match may start, and each speaker's voice
//! is a bank of its own. A clip that only one hero starts ships with that hero. The others form
//! on-demand themes, so no screen waits for them.
mod voice;

use super::{
    Install, PanoramaClosure, Plan, fields::wide, install::compiled, scoped::MapChoice, world,
};
use crate::{Error, Result};
use dotaoss_core::NEUTRAL_ABILITIES;
use dotaoss_proto::AbilityId;
use gemdota2_assets::{Id, Link, NamedPath, SoundBank, SourceSound};
use gemdota2_audio::{
    Bindings, Catalog, ClipId, Cooker, MapAmbience, Phonemes, Point, Routing, Scape, Trigger,
    VoiceBank, Zone,
};
use heatel::{
    Budget, Resource,
    anim::{AnimEvent, AnimationInfo, AnimationSet},
    panorama::{layout_from_resource, read_style},
    sound::soundscapes::placed_soundscapes,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

const MIXERS: &str = "scripts/soundmixers.txt";
const MIX_GRAPH: &str = "sounds/graphs/__main__.vmix_c";
const MANIFEST: &str = "soundevents/soundevents_manifest.vrman_c";
const SOUNDSCAPES: &str = "scripts/soundscapes_manifest.txt";
const PHONEMES: &str = "expressions/heroes/phonemes.txt";
const MAX_PANORAMA_BYTES: usize = 64 << 20;

/// Up to this many heroes a pack carries everything they can say, and their selection stingers.
const FULL_ROSTER: usize = 16;

/// How a blow that set off an item reached its target. Some items sound different for each.
const BLOW_RESULTS: [&str; 2] = ["melee", "ranged"];

const ATTACK: &str = "ACT_DOTA_ATTACK";
const DIE: &str = "ACT_DOTA_DIE";
/// A cry comes within this many tenths of a second of the fall. The body hits the ground later, if
/// there still is one.
const CRY_TENTHS: u32 = 3;

/// Activities a client plays on a unit in the world. Loadout and taunt sequences are not among
/// them, though they name most of the sounds a model has.
const PLAYED_ACTIVITIES: [&str; 10] = [
    "ACT_DOTA_IDLE",
    "ACT_DOTA_RUN",
    "ACT_DOTA_ATTACK",
    "ACT_DOTA_CAST",
    "ACT_DOTA_CHANNEL",
    "ACT_DOTA_DIE",
    "ACT_DOTA_DISABLED",
    "ACT_DOTA_FLAIL",
    "ACT_DOTA_CONSTANT",
    "ACT_DOTA_OVERRIDE",
];

#[derive(Clone, Copy)]
pub(super) struct Input<'a> {
    pub hero_scripts: &'a [NamedPath],
    pub heroes: &'a [String],
    pub hero_abilities: &'a BTreeMap<String, BTreeSet<String>>,
    pub abilities: &'a BTreeSet<String>,
    pub ability_ids: &'a BTreeMap<&'static str, AbilityId>,
    /// The model of every cooked template, heroes included.
    pub models: &'a BTreeMap<String, String>,
    pub maps: &'a [(u16, MapChoice)],
    pub panorama: Option<&'a PanoramaClosure>,
}

pub(super) struct Cooked {
    pub bank: Link<SoundBank>,
    pub hero_clips: BTreeMap<String, BTreeSet<Id>>,
    /// On-demand sounds and voice banks by theme.
    pub themes: BTreeMap<String, BTreeSet<Id>>,
    pub sounds: usize,
}

/// Which on-demand bundles a sound is in. The first theme that starts a clip keeps it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Theme {
    Interface,
    Match,
    Units,
    Items,
    /// Of creeps, summons and whoever else is no hero of this pack.
    Abilities,
    Ambience,
    Draft,
    Music,
    /// Ships with its hero, and only if nothing else starts it. A match must not fetch a whole
    /// hero for the sound of an item. What several heroes use is a theme of its own.
    Hero,
}

impl Theme {
    fn name(self) -> &'static str {
        match self {
            Self::Hero => "heroes",
            Self::Interface => "interface",
            Self::Match => "match",
            Self::Units => "units",
            Self::Items => "items",
            Self::Abilities => "abilities",
            Self::Ambience => "ambience",
            Self::Draft => "draft",
            Self::Music => "music",
        }
    }
}

type Roots<'a> = BTreeMap<Theme, BTreeSet<&'a str>>;

/// Who the clips of heroes ship with.
struct HeroClips {
    /// The clips of one hero alone, in its own bundle.
    owned: BTreeMap<String, BTreeSet<Id>>,
    /// The clips of several heroes, which would otherwise be stored with each of them.
    common: BTreeSet<Id>,
}

/// Cook every sound `input` calls for, or nothing when the install has no sound system.
pub(super) fn cook(install: &Install, input: Input<'_>, plan: &mut Plan) -> Result<Option<Cooked>> {
    if !install.contains(MIXERS) || !install.contains(MANIFEST) {
        return Ok(None);
    }
    let mut studio = Studio::open(install, input)?;
    let places = studio.places()?;
    let voices = studio.voices()?;
    let mut roots = studio.roots();
    for scape in places.iter().flat_map(Place::scapes) {
        roots
            .entry(Theme::Ambience)
            .or_default()
            .extend(scape.events());
    }
    let graph = &studio.cooker.graph;
    for names in roots.values_mut() {
        names.retain(|name| graph.event_definition(name).is_some());
    }
    let names: BTreeSet<&str> = roots.values().flatten().copied().collect();
    if names.is_empty() {
        return Ok(None);
    }
    let mut catalog = Catalog::compile(graph, studio.routing()?, names)
        .map_err(|_| Error::Invalid("sound catalog"))?;
    for voice in &voices {
        catalog
            .require_stacks(graph, voice.stacks())
            .map_err(|_| Error::Invalid("voice stacks"))?;
    }
    let mut shelf = Shelf::new(install);
    let mut themes = shelf.themes(&roots, &catalog, plan)?;
    let heroes = shelf.hero_clips(&studio, &catalog, plan)?;
    themes.insert(Theme::Hero.name().to_owned(), heroes.common);
    for voice in &voices {
        let theme = themes
            .entry(format!("voice_{}", voice.speaker))
            .or_default();
        shelf.voice(voice, theme, plan)?;
    }
    let ambience = places
        .iter()
        .map(|place| Ok((place.map, place.bind(&catalog)?)))
        .collect::<Result<_>>()?;
    let bound_abilities = studio.bound_abilities(&catalog);
    let bank = gemdota2_audio::SoundBank {
        catalog: Arc::new(catalog),
        bindings: studio.bindings,
        bound_abilities,
        ambience,
        phonemes: Phonemes::read(&install.read(PHONEMES)?)
            .map_err(|_| Error::Invalid("phoneme table"))?,
    };
    let bytes = bank
        .encode()
        .map_err(|_| Error::Invalid("sound bank encoding"))?;
    Ok(Some(Cooked {
        bank: plan.sound_bank(bytes)?,
        hero_clips: heroes.owned,
        themes,
        sounds: shelf.links.len() + voices.len() + 1,
    }))
}

struct Studio<'a> {
    install: &'a Install,
    input: Input<'a>,
    cooker: Cooker,
    bindings: Bindings,
}

impl<'a> Studio<'a> {
    fn open(install: &'a Install, input: Input<'a>) -> Result<Self> {
        let mut read = reader(install);
        let mut cooker = Cooker::default();
        cooker
            .load(&mut read, MANIFEST)
            .map_err(|_| Error::Invalid("sound manifest"))?;
        for hero in input.hero_scripts {
            cooker
                .npc(&mut read, &hero.path, &hero.name)
                .map_err(|_| Error::Invalid("hero sound script"))?;
        }
        let mut bindings =
            Bindings::read(&mut read).map_err(|_| Error::Invalid("sound bindings"))?;
        bindings.load_units(&mut cooker, &mut read);
        let markers = collect_markers(install, input.models, &mut bindings)?;
        if let Some(closure) = input.panorama {
            collect_interface(install, closure, &mut bindings)?;
        }
        bindings.resolve(&cooker);
        for (template, sounds) in &markers {
            bindings.borrow_from_animation(Trigger::Animated, template, &sounds.played);
            // A neutral creep has no other death sound, and its body may be gone before it plays
            // one. A hero without one says its last words, and what its body drops is the
            // animation's.
            if !input.heroes.iter().any(|hero| hero == template) {
                bindings.borrow_from_animation(Trigger::Death, template, &sounds.death);
            }
        }
        Ok(Self {
            install,
            input,
            cooker,
            bindings,
        })
    }

    fn routing(&self) -> Result<Routing> {
        let mixers = self.install.read(MIXERS)?;
        let graph = self
            .install
            .contains(MIX_GRAPH)
            .then(|| self.install.read(MIX_GRAPH))
            .transpose()?;
        Routing::read(&mixers, graph.as_deref()).map_err(|_| Error::Invalid("sound routing"))
    }

    fn events<'s>(&'s self, roles: &'s [Trigger], subject: &str) -> Vec<&'s str> {
        let role = |&role: &Trigger| self.bindings.bindings(role, subject);
        roles
            .iter()
            .flat_map(role)
            .map(|binding| binding.event.as_str())
            .collect()
    }

    fn table<'s>(&'s self, roles: &'s [Trigger]) -> impl Iterator<Item = &'s str> {
        roles.iter().flat_map(move |&role| {
            let subjects = self.bindings.subjects(role);
            subjects.flat_map(move |subject| self.bindings.events(role, subject))
        })
    }

    fn roots(&self) -> Roots<'_> {
        let mut roots = Roots::new();
        let mut add = |theme, names: Vec<_>| roots.entry(theme).or_default().extend(names);
        let heroes = self.input.hero_abilities.values();
        // A creep casts some abilities of a hero that is not in the match.
        let creeps = |key: &String| NEUTRAL_ABILITIES.iter().any(|creep| creep.def.key == key);
        let owned = |key: &String| heroes.clone().any(|own| own.contains(key)) && !creeps(key);
        for ability in self.input.abilities {
            let theme = if owned(ability) {
                Theme::Hero
            } else {
                Theme::Abilities
            };
            add(theme, self.events(&Trigger::ABILITY, ability));
        }
        let mut draft = vec![Trigger::Pick, Trigger::Ban];
        if self.input.heroes.len() <= FULL_ROSTER {
            draft.push(Trigger::HeroSelected);
        }
        for template in self.input.models.keys() {
            let hero = self.input.heroes.contains(template);
            add(
                if hero { Theme::Hero } else { Theme::Units },
                self.events(&Trigger::UNIT, template),
            );
        }
        for hero in self.input.heroes {
            for &role in &draft {
                add(Theme::Draft, self.bindings.events(role, hero).collect());
            }
        }
        let reach = BLOW_RESULTS.map(|label| self.bindings.result(label));
        let struck: Vec<Trigger> = reach.into_iter().flatten().collect();
        for item in &dotaoss_core::ITEMS {
            add(Theme::Items, self.events(&Trigger::ITEM, item.key));
            for &role in &struck {
                add(Theme::Items, self.bindings.events(role, item.key).collect());
            }
        }
        for (theme, roles) in [
            (
                Theme::Interface,
                &[Trigger::Interface, Trigger::Panorama][..],
            ),
            (Theme::Match, &Trigger::MATCH),
            (Theme::Music, &[Trigger::Music]),
        ] {
            add(theme, self.table(roles).collect());
        }
        roots
    }

    fn bound_abilities(&self, catalog: &Catalog) -> Vec<u16> {
        let bound = |key: &&String| {
            let mut events = self.bindings.events(Trigger::AbilityCast, key);
            events.any(|name| catalog.event(name).is_some())
        };
        let abilities = self.input.abilities.iter().filter(bound);
        let ids: BTreeSet<u16> = abilities
            .filter_map(|key| self.input.ability_ids.get(key.as_str()))
            .map(|id| id.0)
            .collect();
        ids.into_iter().collect()
    }

    /// The soundscapes the maps place. One named for a time of day plays only then.
    fn places(&mut self) -> Result<Vec<Place>> {
        if self.input.maps.is_empty() || !self.install.contains(SOUNDSCAPES) {
            return Ok(Vec::new());
        }
        let scapes = Cooker::soundscapes(&mut reader(self.install), SOUNDSCAPES)
            .map_err(|_| Error::Invalid("soundscapes"))?;
        let mut places = Vec::new();
        for &(map, choice) in self.input.maps {
            let mut place = Place {
                map,
                ..Place::default()
            };
            for placed in world::entity_lumps(self.install, choice.world_path())?
                .iter()
                .flat_map(|lump| placed_soundscapes(&lump.entities))
            {
                let Some(scape) = scapes.get(&placed.name) else {
                    continue;
                };
                let scape = self
                    .cooker
                    .ambience(scape)
                    .map_err(|_| Error::Invalid("soundscape"))?;
                if placed.name.ends_with("_day") {
                    place.day = Some(scape);
                } else if placed.name.ends_with("_night") {
                    place.night = Some(scape);
                } else {
                    let [x, y, z] = placed.origin;
                    let origin = Point([milli(x)?, milli(y)?, milli(z)?]);
                    let radius = milli(placed.radius)?.unsigned_abs();
                    place.zones.push((origin, radius.into(), scape));
                }
            }
            places.push(place);
        }
        Ok(places)
    }
}

/// Thousandths of a map unit, in which the audio crate measures the world.
fn milli(units: f64) -> Result<i32> {
    let thousandths = (wide(units as f32, 16)? * 1000) >> 16;
    i32::try_from(thousandths).map_err(|_| Error::Invalid("soundscape position"))
}

/// One map's soundscapes before the catalogue numbers their events.
#[derive(Default)]
struct Place {
    map: u16,
    day: Option<Scape>,
    night: Option<Scape>,
    zones: Vec<(Point, u64, Scape)>,
}

impl Place {
    fn scapes(&self) -> impl Iterator<Item = &Scape> {
        let zones = self.zones.iter().map(|(_, _, scape)| scape);
        self.day.iter().chain(&self.night).chain(zones)
    }

    fn bind(&self, catalog: &Catalog) -> Result<MapAmbience> {
        let bind = |scape: &Scape| {
            scape
                .bind(catalog)
                .map_err(|_| Error::Invalid("soundscape event"))
        };
        let whole = |scape: &Option<Scape>| scape.as_ref().map(bind).transpose();
        Ok(MapAmbience {
            day: whole(&self.day)?.unwrap_or_default(),
            night: whole(&self.night)?.unwrap_or_default(),
            zones: self
                .zones
                .iter()
                .map(|&(origin, radius, ref scape)| {
                    Ok(Zone {
                        origin,
                        radius,
                        program: bind(scape)?,
                    })
                })
                .collect::<Result<_>>()?,
        })
    }
}

/// Clips by path, scheduled once whichever cue asks first.
struct Shelf<'a> {
    install: &'a Install,
    links: BTreeMap<String, Link<SourceSound>>,
    claimed: BTreeSet<Id>,
}

impl<'a> Shelf<'a> {
    fn new(install: &'a Install) -> Self {
        Self {
            install,
            links: BTreeMap::new(),
            claimed: BTreeSet::new(),
        }
    }

    /// None when the install names a clip it does not have.
    fn clip(&mut self, path: &str, plan: &mut Plan) -> Result<Option<Link<SourceSound>>> {
        let target = compiled(path);
        if let Some(&link) = self.links.get(&target) {
            return Ok(Some(link));
        }
        if !self.install.contains(&target) {
            return Ok(None);
        }
        let link = plan.source_sound(path)?;
        self.links.insert(target, link);
        Ok(Some(link))
    }

    fn reach<'e>(
        &mut self,
        catalog: &Catalog,
        events: impl IntoIterator<Item = &'e str>,
        plan: &mut Plan,
    ) -> Result<BTreeSet<Id>> {
        let mut clips: BTreeSet<ClipId> = BTreeSet::new();
        for event in events.into_iter().filter_map(|name| catalog.event(name)) {
            catalog.reachable_clips(event, &mut clips);
        }
        let mut ids = BTreeSet::new();
        for clip in clips {
            let link = self.clip(catalog.path(clip), plan)?;
            ids.extend(link.map(|link| link.id()));
        }
        Ok(ids)
    }

    /// Those of them that no theme keeps yet.
    fn unclaimed<'e>(
        &mut self,
        catalog: &Catalog,
        events: impl IntoIterator<Item = &'e str>,
        plan: &mut Plan,
    ) -> Result<BTreeSet<Id>> {
        let mut ids = self.reach(catalog, events, plan)?;
        ids.retain(|id| !self.claimed.contains(id));
        Ok(ids)
    }

    /// Attribute each clip to the hero it belongs to.
    fn hero_clips(
        &mut self,
        studio: &Studio<'_>,
        catalog: &Catalog,
        plan: &mut Plan,
    ) -> Result<HeroClips> {
        let input = studio.input;
        let mut owned = BTreeMap::new();
        let mut owners: BTreeMap<Id, usize> = BTreeMap::new();
        for hero in input.heroes {
            let mut events = studio.events(&Trigger::UNIT, hero);
            for ability in input.hero_abilities.get(hero).into_iter().flatten() {
                events.extend(studio.events(&Trigger::ABILITY, ability));
            }
            let clips = self.unclaimed(catalog, events, plan)?;
            for &clip in &clips {
                *owners.entry(clip).or_default() += 1;
            }
            owned.insert(hero.clone(), clips);
        }
        self.claimed.extend(owners.keys());
        for clips in owned.values_mut() {
            clips.retain(|clip| owners[clip] == 1);
        }
        owners.retain(|_, owners| *owners > 1);
        Ok(HeroClips {
            owned,
            common: owners.into_keys().collect(),
        })
    }

    fn themes(
        &mut self,
        roots: &Roots<'_>,
        catalog: &Catalog,
        plan: &mut Plan,
    ) -> Result<BTreeMap<String, BTreeSet<Id>>> {
        let mut themes = BTreeMap::new();
        for (theme, events) in roots.iter().filter(|(theme, _)| **theme != Theme::Hero) {
            let ids = self.unclaimed(catalog, events.iter().copied(), plan)?;
            self.claimed.extend(&ids);
            themes.insert(theme.name().to_owned(), ids);
        }
        Ok(themes)
    }

    fn voice(
        &mut self,
        voice: &VoiceBank,
        theme: &mut BTreeSet<Id>,
        plan: &mut Plan,
    ) -> Result<()> {
        let bytes = voice.encode().map_err(|_| Error::Invalid("voice bank"))?;
        let mut clips = Vec::new();
        for path in voice.clips() {
            clips.extend(self.clip(path, plan)?);
        }
        let ids = clips.iter().map(|clip| clip.id());
        theme.extend(ids.filter(|&id| self.claimed.insert(id)));
        theme.insert(plan.voice_bank(&voice.speaker, bytes, clips)?.id());
        Ok(())
    }
}

/// Scripts name a source path or its compiled one. Both read the compiled file.
fn reader(install: &Install) -> impl FnMut(&str) -> std::result::Result<Vec<u8>, String> {
    move |path| {
        let compiled = compiled(path);
        let path = if install.contains(path) {
            path
        } else {
            &compiled
        };
        install.read(path).map_err(|e| e.to_string())
    }
}

/// The soundevents a model's own sequences name.
#[derive(Clone, Default)]
struct Markers {
    played: BTreeSet<String>,
    /// Those that every attack sequence names, so the animation can be left to start them.
    attack: BTreeSet<String>,
    /// The cry that every death sequence begins with.
    death: BTreeSet<String>,
}

/// Bind what the played sequences of every cooked model name themselves.
fn collect_markers<'a>(
    install: &Install,
    models: &'a BTreeMap<String, String>,
    bindings: &mut Bindings,
) -> Result<BTreeMap<&'a str, Markers>> {
    let mut by_model: BTreeMap<&str, Markers> = BTreeMap::new();
    let mut markers = BTreeMap::new();
    for (template, model) in models {
        if !by_model.contains_key(model.as_str()) {
            by_model.insert(model, model_sounds(install, model)?);
        }
        let sounds = &by_model[model.as_str()];
        sounds.played.iter().for_each(|name| bindings.marker(name));
        for role in [Trigger::PreAttack, Trigger::AttackLaunched] {
            bindings.yield_to_animation(role, template, &sounds.attack);
        }
        markers.insert(template.as_str(), sounds.clone());
    }
    Ok(markers)
}

fn model_sounds(install: &Install, model: &str) -> Result<Markers> {
    let path = compiled(model);
    if !install.contains(&path) {
        return Ok(Markers::default());
    }
    let bytes = install.read(&path)?;
    // A static prop has no sequences to name a sound.
    let Ok(set) = AnimationSet::read(&Resource::parse(&bytes)?) else {
        return Ok(Markers::default());
    };
    let sounds = |clip: &AnimationInfo| -> BTreeSet<String> {
        let names = clip.events.iter().filter_map(marker_sound);
        names.map(str::to_owned).collect()
    };
    let acts = |clip: &&AnimationInfo, played: &dyn Fn(&str) -> bool| {
        clip.activity_entries.iter().any(|a| played(&a.name))
    };
    let listed = |activity: &str| PLAYED_ACTIVITIES.iter().any(|p| activity.starts_with(p));
    let common = |activity: &str, counts: &dyn Fn(&AnimationInfo, &AnimEvent) -> bool| {
        let clips = set.clips.iter().filter(|c| acts(c, &|a| a == activity));
        let named = clips.map(|clip| {
            let events = clip.events.iter().filter(|event| counts(clip, event));
            let names = events.filter_map(marker_sound).map(str::to_owned);
            names.collect::<BTreeSet<String>>()
        });
        named.reduce(|a, b| &a & &b).unwrap_or_default()
    };
    let cry =
        |clip: &AnimationInfo, event: &AnimEvent| event.frame * 10 <= CRY_TENTHS * clip.fps as u32;
    let played = set.clips.iter().filter(|c| acts(c, &listed));
    Ok(Markers {
        played: played.flat_map(sounds).collect(),
        attack: common(ATTACK, &|_, _| true),
        death: common(DIE, &cry),
    })
}

/// A backstab marker sounds only for a blow from behind, which no fact tells.
fn marker_sound(marker: &AnimEvent) -> Option<&str> {
    let heard = marker.name != "AE_DOTA_PLAY_SOUND_ATTACK_BACKSTAB";
    gemdota2_audio::marker_name(marker).filter(|name| heard && !name.is_empty())
}

fn collect_interface(
    install: &Install,
    closure: &PanoramaClosure,
    bindings: &mut Bindings,
) -> Result<()> {
    for path in &closure.layouts {
        let bytes = install.read(path)?;
        let resource = Resource::parse(&bytes)?;
        bindings.layout(&layout_from_resource(
            &resource,
            &mut Budget::new(MAX_PANORAMA_BYTES),
        )?);
    }
    for path in &closure.stylesheets {
        bindings.stylesheet(&read_style(&install.read(path)?)?);
    }
    Ok(())
}
