//! Unified platform-neutral W3C input event vocabulary and transport status projection.
use dotaoss_proto::{EntityId, SlotId};
use gemdota2_engine::api::{Authority, Gesture, Keys, Perspective};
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
        repeat: bool,
    },
    Pointer {
        source: Pointer,
        gesture: Gesture,
        pixel: [u32; 2],
        shift: bool,
    },
    /// The pointer is over nothing any more. Keys are still heard of.
    PointerLost {
        source: Pointer,
    },
    /// Neither the pointer nor a key is heard of any more, not even as it goes up.
    FocusLost,
    Wheel {
        steps: i32,
    },
    Resize {
        size: [u32; 2],
    },
}

/// Snapshot of transportable playback state for headless inspection and Panorama binding.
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

/// Resolve physical pan key slots (`0=left, 1=right, 2=up, 3=down`) from W3C `KeyboardEvent.code`
/// strictly according to `Authority` capabilities (unseated observers get WASD + arrows, and players
/// the keys that they have bound to it).
#[must_use]
pub(crate) fn pan_key_slot(
    code: &str,
    modifiers: Modifiers,
    auth: Authority,
    keys: &Keys,
) -> Option<usize> {
    if modifiers.ctrl || modifiers.alt {
        return None;
    }
    if auth.seat.is_none() {
        if modifiers.shift {
            return None;
        }
        match code {
            "KeyA" | "ArrowLeft" => Some(0),
            "KeyD" | "ArrowRight" => Some(1),
            "KeyW" | "ArrowUp" => Some(2),
            "KeyS" | "ArrowDown" => Some(3),
            _ => None,
        }
    } else {
        keys.pan_of_code(code).map(usize::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gemdota2_engine::api::{PauseRight, Perspectives, Tick};

    #[test]
    fn spectator_and_seekable_bare_arrows_pan_while_shift_arrows_yield_to_seek() {
        let keys = Keys::default().with_playback_defaults();
        let seekable = Authority {
            seat: None,
            perspectives: Perspectives::ALL,
            pause: PauseRight::Local,
            rate: true,
            seek: Some((Tick::new(0), Tick::new(1000))),
        };
        let bare = Modifiers::default();
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        assert_eq!(pan_key_slot("ArrowLeft", bare, seekable, &keys), Some(0));
        assert_eq!(pan_key_slot("ArrowRight", bare, seekable, &keys), Some(1));
        assert_eq!(pan_key_slot("ArrowUp", bare, seekable, &keys), Some(2));
        assert_eq!(pan_key_slot("ArrowDown", bare, seekable, &keys), Some(3));
        assert_eq!(pan_key_slot("ArrowLeft", shift, seekable, &keys), None);
        assert_eq!(pan_key_slot("ArrowRight", shift, seekable, &keys), None);
    }
}
