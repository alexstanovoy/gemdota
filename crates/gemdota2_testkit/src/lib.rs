//! Headless host and sourced assertions for DotaOSS scenarios.

pub use gemdota2_engine::api::Manual;
use std::fmt::Debug;

pub struct Expected<T> {
    kind: &'static str,
    source: &'static str,
    value: T,
}

impl<T> Expected<T> {
    pub fn owner(rule: &'static str, value: T) -> Self {
        Self {
            kind: "owner",
            source: rule,
            value,
        }
    }

    pub fn contract(reference: &'static str, value: T) -> Self {
        Self {
            kind: "contract",
            source: reference,
            value,
        }
    }

    pub fn self_check(invariant: &'static str, value: T) -> Self {
        Self {
            kind: "self-check",
            source: invariant,
            value,
        }
    }
}

#[track_caller]
pub fn expect<T: Debug + PartialEq>(actual: T, expected: Expected<T>) {
    assert!(
        !expected.source.trim().is_empty(),
        "missing expectation source"
    );
    assert_eq!(
        actual, expected.value,
        "{} — {}",
        expected.kind, expected.source
    );
}

mod mix;
pub use mix::mix_offline;

mod network;
pub use network::ScriptedNetwork;

mod par;
pub use par::par_map;

#[cfg(any(feature = "cook", feature = "capture"))]
pub use gemdota2_cooker::{HeroKit, all_hero_kits};

#[cfg(unix)]
mod relay;
#[cfg(unix)]
pub use relay::Relay;

mod server;
pub use server::{Client, RawWire, Server, all_hero_ids};

mod install;
pub use install::{Install, resolve_dota_dir};

// Reuse the installed Panorama index and font fixture for every client path.
#[path = "../../gemdota2_ui/tests/real/mod.rs"]
pub mod panorama;

// Use the lane's exact installed-resource decoder for particle scenarios.
#[path = "../../gemdota2_particles/tests/support/mod.rs"]
pub mod particles;

pub mod synthetic_vmdl;

pub mod stage;

#[cfg(feature = "capture")]
pub mod capture;
#[cfg(feature = "capture")]
pub use capture::cases;

/// The name of the card of a hero in the grids of heroes, whose keys count from one.
#[must_use]
pub fn hero_card(hero: dotaoss_proto::HeroId) -> String {
    format!("Card{}", u32::from(hero.0) + 1)
}

/// Locate the first descendant panel of `scope` whose stock `onactivate` attribute contains `needle`.
#[must_use]
pub fn find_panel_by_onactivate(
    ui: &gemdota2_ui::Ui,
    scope: gemdota2_ui::PanelId,
    needle: &str,
) -> Option<gemdota2_ui::PanelId> {
    ui.descendants(scope).ok()?.iter().find_map(|p| {
        p.attr("onactivate")
            .is_some_and(|v| v.contains(needle))
            .then_some(p.id)
    })
}
