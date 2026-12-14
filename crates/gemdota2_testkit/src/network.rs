//! The tap is before Seat, so presentation never supplies its own oracle.
//! Store only complete inbound frames, in memory for the duration of a scenario.
use dotaoss_proto::{ServerMsg, encode_frame_to_vec};
use gemdota2_engine::api::{Duration, Instant};

#[derive(Default)]
pub struct ScriptedNetwork {
    packets: Vec<(Instant, Vec<u8>)>,
    bytes: usize,
}

impl ScriptedNetwork {
    pub(crate) fn record_raw(&mut self, at: Instant, frame: Vec<u8>) {
        self.bytes += frame.len();
        assert!(
            self.bytes <= 32 << 20 && self.packets.len() < 4096,
            "scenario trace limit"
        );
        self.packets.push((at, frame));
    }

    pub(crate) fn record(&mut self, at: Instant, message: &ServerMsg) {
        let frame = encode_frame_to_vec(message).expect("server frame");
        self.record_raw(at, frame);
    }

    /// Delay is per packet. A TCP stream cannot overtake a stalled predecessor.
    pub fn deliveries(
        &self,
        mut delay: impl FnMut(Instant) -> Duration,
    ) -> impl Iterator<Item = (Instant, &[u8])> {
        let mut frontier = None;
        self.packets.iter().map(move |(stamp, frame)| {
            let due = stamp.after(delay(*stamp)).expect("scripted time range");
            let arrival = due.max(frontier.unwrap_or(due));
            frontier = Some(arrival);
            (arrival, frame.as_slice())
        })
    }
}
