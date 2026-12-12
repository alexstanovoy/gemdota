//! Headless host and sourced assertions for DotaOSS scenarios.

use gemdota2_engine::api::ClockPort;
use std::{fmt::Debug, time::Duration};

#[derive(Default)]
pub struct Manual {
    pub nanos: u64,
}
impl ClockPort for Manual {
    fn read(&self) -> Duration {
        Duration::from_nanos(self.nanos)
    }
}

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

mod network;
pub use network::ScriptedNetwork;

mod server;
pub use server::{Client, Server};

mod install;
pub use install::Install;

// Reuse the installed Panorama index and font fixture for every client path.
#[path = "../../gemdota2_ui/tests/real/mod.rs"]
pub mod panorama;
