//! Step 6: audio banks and per-theme/per-hero sound clip routing.
use super::{
    CookOptions, CookOutput, heroes::CookedHeroes, map::CookedMaps, scripts::CookedScripts,
};
use crate::{Install, PanoramaClosure, Result, audio};
use gemdota2_assets::{Link, SoundBank};
use std::collections::BTreeMap;

pub(super) struct CookedSounds {
    pub(super) sound_bank: Option<Link<SoundBank>>,
    pub(super) sound_count: usize,
}

pub(super) fn cook_sounds(
    options: &CookOptions,
    install: &Install,
    cooked_maps: &CookedMaps,
    heroes: &CookedHeroes,
    scripts: &CookedScripts,
    (panorama, cooked_models): (&Option<PanoramaClosure>, &BTreeMap<String, String>),
    out: &mut CookOutput<'_>,
) -> Result<CookedSounds> {
    let sound_maps = &cooked_maps.sound_maps;
    let plan = &mut *out.plan;
    let roots = &mut *out.roots;
    let mut sound_bank = None;
    let mut sound_count = 0usize;
    if options.include_audio
        && let Some(cooked) = audio::cook(
            install,
            audio::Input {
                hero_scripts: &scripts.cook_hero_scripts,
                heroes: &heroes.selected_heroes,
                hero_abilities: &heroes.hero_abilities,
                abilities: &heroes.abilities,
                models: cooked_models,
                maps: sound_maps,
                panorama: panorama.as_ref(),
            },
            plan,
        )?
    {
        sound_bank = Some(cooked.bank);
        sound_count = cooked.sounds;
        roots.boot.insert(cooked.bank.id());
        roots.audio = cooked.themes;
        for (hero, clips) in cooked.hero_clips {
            let theme = heroes
                .hero_name_to_id
                .get(&hero)
                .and_then(|id| roots.heroes.get(id))
                .map(|entry| format!("hero_{}", entry.slug))
                .unwrap_or_else(|| audio::Theme::Hero.name().to_owned());
            roots.audio.entry(theme).or_default().extend(clips);
        }
    }
    Ok(CookedSounds {
        sound_bank,
        sound_count,
    })
}
