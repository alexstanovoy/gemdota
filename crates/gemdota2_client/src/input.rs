//! Unified platform-neutral W3C input event vocabulary and transport status projection.
use dotaoss_proto::{EntityId, SlotId, Team};
use gemdota2_engine::api::{Authority, Gesture, Perspective, Speed};
use gemdota2_ui::Pointer;

/// Modifier keys held during a physical keyboard edge.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub alt: bool,
    pub ctrl: bool,
    pub shift: bool,
}

/// Platform-neutral host input event using W3C `KeyboardEvent.code` strings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostEvent<'a> {
    Key {
        code: &'a str,
        modifiers: Modifiers,
        down: bool,
    },
    Pointer {
        source: Pointer,
        gesture: Gesture,
        pixel: [u32; 2],
        shift: bool,
    },
    PointerLost {
        source: Pointer,
    },
    Wheel {
        steps: i32,
    },
    Resize {
        size: [u32; 2],
    },
}

/// Snapshot of transportable playback state for native window titlebars and web UI controls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransportStatus {
    pub tick: u32,
    pub first_tick: u32,
    pub last_keyframe_tick: u32,
    pub rate_hz: u16,
    pub game_micros: i64,
    pub paused: bool,
    pub speed_quarters: u8,
    pub perspective: Perspective,
    pub focus_seat: Option<SlotId>,
    pub selected_unit: Option<EntityId>,
    pub finished: bool,
}

impl TransportStatus {
    /// Formatted window title describing clock, speed, transport state, and viewpoint.
    #[must_use]
    pub fn title(&self) -> String {
        let secs = self.game_micros / 1_000_000;
        let sign = if secs < 0 { "-" } else { "" };
        let abs = secs.unsigned_abs();
        let speed = Speed::from_quarters(self.speed_quarters)
            .unwrap_or(Speed::Normal)
            .label();
        let state = if self.finished {
            "END"
        } else if self.paused {
            "PAUSED"
        } else {
            "PLAY"
        };
        let side = match self.perspective {
            Perspective::Spectator => "Spectator",
            Perspective::Team(Team::Radiant) => "Radiant",
            Perspective::Team(Team::Dire) => "Dire",
            Perspective::Team(_) => "Team",
        };
        format!(
            "DotaOSS | {sign}{:02}:{:02} | {speed} {state} | {side}",
            abs / 60,
            abs % 60
        )
    }

    /// Compact JSON representation for browser control overlays.
    #[must_use]
    pub fn to_json(&self) -> String {
        let side = self.perspective.as_str();
        format!(
            "{{\"tick\":{},\"first_tick\":{},\"last_keyframe_tick\":{},\"rate_hz\":{},\"game_micros\":{},\"paused\":{},\"speed_quarters\":{},\"perspective\":\"{side}\",\"finished\":{}}}",
            self.tick,
            self.first_tick,
            self.last_keyframe_tick,
            self.rate_hz,
            self.game_micros,
            self.paused,
            self.speed_quarters,
            self.finished,
        )
    }
}

/// Resolve physical pan key slots (`0=left, 1=right, 2=up, 3=down`) from W3C `KeyboardEvent.code`
/// strictly according to `Authority` capabilities (unseated observers get WASD + arrows).
#[must_use]
pub(crate) fn pan_key_slot(code: &str, modifiers: Modifiers, auth: Authority) -> Option<usize> {
    if modifiers.ctrl || modifiers.alt {
        return None;
    }
    if auth.seat.is_none() {
        match code {
            "KeyA" => Some(0),
            "KeyD" => Some(1),
            "KeyW" | "ArrowUp" => Some(2),
            "KeyS" | "ArrowDown" => Some(3),
            "ArrowLeft" if auth.seek.is_none() => Some(0),
            "ArrowRight" if auth.seek.is_none() => Some(1),
            _ => None,
        }
    } else {
        match code {
            "ArrowLeft" => Some(0),
            "ArrowRight" => Some(1),
            "ArrowUp" => Some(2),
            "ArrowDown" => Some(3),
            _ => None,
        }
    }
}
