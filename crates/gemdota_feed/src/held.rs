//! What a player keeps of a match that goes on without them, to take their seat back: at once when the
//! connection breaks, and later as another process or a page that was loaded again.
use crate::{MatchError, framing::Framing};
use dotaoss_proto::{
    ClientMsg, MatchAction, RejectReason, Role, SeatKey, ServerMsg, encode_frame_to_vec,
};
use gemdota_engine::api::{Duration, Instant};
use std::collections::VecDeque;

/// The first line of a seat that was written down. Another version of it is another line.
const FORMAT: &str = "dotaoss-seat 1";
/// The longest address, matching coordinator endpoint URL bounds (`MAX_ENDPOINT_URL_LEN`).
const MAX_ADDRESS_BYTES: usize = 512;

/// The seat of a player in a match that has begun, and where to ask for it.
///
/// The key is all that a server asks of whoever wants the seat, so it is kept as a secret: it is never
/// printed, and nothing else that is secret is kept with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldSeat {
    address: String,
    name: String,
    key: SeatKey,
}

impl HeldSeat {
    /// The longest text of a seat (format, hex key, 512-byte address, and 64-byte name).
    pub const MAX_TEXT_BYTES: usize = 1024;

    /// Nothing for an address or a name that no server could have been asked with.
    #[must_use]
    pub fn new(address: &str, name: &str, key: SeatKey) -> Option<Self> {
        let is_odd = |letter: char| letter.is_control() || letter.is_whitespace();
        let is_address =
            !address.is_empty() && address.len() <= MAX_ADDRESS_BYTES && !address.contains(is_odd);
        let is_name = dotaoss_core::name_fault(name).is_none();
        (is_address && is_name).then(|| Self {
            address: address.to_owned(),
            name: name.to_owned(),
            key,
        })
    }

    #[must_use]
    pub fn address(&self) -> &str {
        &self.address
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub fn key(&self) -> SeatKey {
        self.key
    }

    /// How whoever has the seat greets its server.
    #[must_use]
    pub fn hello(&self) -> ClientMsg {
        ClientMsg::hello(Role::Player, self.name.clone(), Some(self.key))
    }

    /// What to do on a connection that is there only to give the seat up, after the server has said
    /// this. The player leaves for good only when the server gives them this very seat. One that was
    /// started again has another match by now, or a lobby, and gives a stranger a seat there: to leave
    /// that one for good would call off the match of others.
    #[must_use]
    pub fn farewell(&self, heard: &ServerMsg) -> FarewellStep {
        match heard {
            ServerMsg::Welcome {
                slot: Some(_),
                rejoin,
                ..
            } if *rejoin == self.key => FarewellStep::Say(ClientMsg::Match(MatchAction::Leave)),
            ServerMsg::Refused {
                reason: RejectReason::SeatHeld,
            } => FarewellStep::AskAgain,
            ServerMsg::Welcome { .. }
            | ServerMsg::Refused { .. }
            | ServerMsg::MatchOver { .. }
            | ServerMsg::MatchAborted { .. } => FarewellStep::Over,
            _ => FarewellStep::Listen,
        }
    }

    /// The seat as a host writes it down. It ends with an empty line, so that a text which was cut
    /// short is told from a whole one.
    #[must_use]
    pub fn to_text(&self) -> String {
        let key = self.key.to_hex();
        format!("{FORMAT}\n{key}\n{}\n{}\n", self.address, self.name)
    }

    /// The seat that was written down. Nothing for a text that is damaged, or that is of another
    /// version.
    #[must_use]
    pub fn from_text(text: &str) -> Option<Self> {
        if text.len() > Self::MAX_TEXT_BYTES {
            return None;
        }
        let mut lines = text.split('\n');
        let mut line = || lines.next();
        let [format, key, address, name, end] = [line()?, line()?, line()?, line()?, line()?];
        if format != FORMAT || !end.is_empty() || line().is_some() {
            return None;
        }
        Self::new(address, name, SeatKey::from_hex(key)?)
    }
}

/// What a host does next on the connection over which a seat is given up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FarewellStep {
    Listen,
    /// Say this, and hang up once the server has read it.
    Say(ClientMsg),
    /// Hang up and dial again in a while: the server has yet to let go of the connection before.
    AskAgain,
    /// Hang up. There is nobody to tell.
    Over,
}

/// Gives a seat up for good, for a page: a native client has `dotaoss_client_sdk::Net` for it. Whoever has
/// the sockets asks what comes next.
pub struct Farewell {
    seat: HeldSeat,
    framing: Framing,
    redials: Redials,
    /// When to dial. Nothing while there is a connection.
    due: Option<Instant>,
    ends: Option<Instant>,
    unsaid: VecDeque<ClientMsg>,
    is_over: bool,
}

impl Farewell {
    #[must_use]
    pub fn new(seat: HeldSeat, at: Instant) -> Self {
        Self {
            seat,
            framing: Framing::default(),
            redials: Redials::TO_LEAVE,
            due: Some(at),
            ends: at.after(Redials::LONGEST_FAREWELL).ok(),
            unsaid: VecDeque::new(),
            is_over: false,
        }
    }

    /// Whether it is time to dial. What there is to say from then on is for the new connection.
    pub fn redials(&mut self, at: Instant) -> bool {
        self.is_over |= self.ends.is_none_or(|ends| ends <= at);
        let is_due = !self.is_over && self.due.take_if(|due| *due <= at).is_some();
        if is_due {
            self.framing = Framing::default();
            self.unsaid = [self.seat.hello()].into();
        }
        is_due
    }

    pub fn outgoing(&mut self) -> Result<Option<Vec<u8>>, MatchError> {
        if let Some(preamble) = self.framing.preamble() {
            return Ok(Some(preamble));
        }
        let word = self.unsaid.pop_front();
        let frame = word.map(|word| encode_frame_to_vec(&word));
        frame.transpose().map_err(MatchError::Codec)
    }

    /// Hear the server out. False to hang up.
    pub fn incoming(&mut self, frame: &[u8]) -> bool {
        let step = match self.framing.read(frame) {
            Ok(None) => FarewellStep::Listen,
            Ok(Some(ServerMsg::Ping)) => FarewellStep::Say(ClientMsg::Pong),
            Ok(Some(ServerMsg::Echo { .. })) => FarewellStep::Over,
            Ok(Some(heard)) => self.seat.farewell(&heard),
            // A server of another build has not got the match any more.
            Err(_) => FarewellStep::Over,
        };
        match step {
            FarewellStep::Listen => true,
            FarewellStep::Say(ClientMsg::Pong) => {
                self.unsaid.push_back(ClientMsg::Pong);
                true
            }
            FarewellStep::Say(word) => {
                // The server answers this one as it has read all that was said before.
                self.unsaid.extend([word, ClientMsg::Probe { id: 0 }]);
                true
            }
            FarewellStep::AskAgain => false,
            FarewellStep::Over => {
                self.is_over = true;
                false
            }
        }
    }

    /// The connection is gone, or was never there.
    pub fn on_disconnect(&mut self, at: Instant) {
        let wait = self.redials.next_wait();
        self.due = wait.and_then(|wait| at.after(wait).ok());
        self.is_over |= self.due.is_none();
    }

    #[must_use]
    pub fn is_over(&self) -> bool {
        self.is_over
    }
}

/// When to dial again after a connection broke.
///
/// A native client leaves that to `dotaoss_client_sdk::Redial`, which a page does not have. Both take the
/// numbers from here or are held to them by a test, so that a player waits as long on either.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Redials {
    /// Attempts after one break before giving up.
    pub attempts: u32,
    /// The wait before the first attempt. Each that fails doubles it.
    pub first_wait: Duration,
    pub longest_wait: Duration,
    spent: u32,
}

impl Redials {
    /// To come back to a match, for about two and a half minutes.
    pub const TO_A_MATCH: Self = Self::new(40, 4_000);
    /// To give a seat up, for about nine seconds. A server lets go of a dead connection after five.
    pub const TO_LEAVE: Self = Self::new(8, 2_000);
    /// The longest that a farewell takes with all its attempts, however slow the server is.
    pub const LONGEST_FAREWELL: Duration = Duration::from_nanos(15_000_000_000);

    const fn new(attempts: u32, longest_wait_millis: u64) -> Self {
        Self {
            attempts,
            first_wait: Duration::from_nanos(100_000_000),
            longest_wait: Duration::from_nanos(longest_wait_millis * 1_000_000),
            spent: 0,
        }
    }

    /// How long to wait before the next attempt. Nothing once all are spent.
    pub fn next_wait(&mut self) -> Option<Duration> {
        if self.spent == self.attempts {
            return None;
        }
        let doubled = self.first_wait.nanos() << self.spent.min(16);
        self.spent += 1;
        Some(Duration::from_nanos(doubled.min(self.longest_wait.nanos())))
    }

    /// A server has answered, so that the next break begins anew.
    pub fn answered(&mut self) {
        self.spent = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dotaoss_proto::{PlayerId, SlotId, TickMode};

    fn seat() -> HeldSeat {
        HeldSeat::new("ws://127.0.0.1:7420", "Miracle Maker", SeatKey([0xa5; 32])).expect("a seat")
    }

    #[test]
    fn a_seat_that_was_written_down_is_read_back() {
        let text = seat().to_text();
        assert!(text.len() <= HeldSeat::MAX_TEXT_BYTES);
        assert_eq!(HeldSeat::from_text(&text), Some(seat()));
    }

    #[test]
    fn the_longest_seat_fits_what_a_host_reads() {
        let address = "a".repeat(MAX_ADDRESS_BYTES);
        let name = "n".repeat(dotaoss_proto::MAX_ANNOUNCED_NAME_BYTES);
        let longest = HeldSeat::new(&address, &name, SeatKey([0; 32])).expect("a seat");
        assert!(longest.to_text().len() <= HeldSeat::MAX_TEXT_BYTES);
        assert_eq!(HeldSeat::from_text(&longest.to_text()), Some(longest));
    }

    #[test]
    fn a_text_that_was_cut_short_anywhere_is_no_seat() {
        let text = seat().to_text();
        for end in 0..text.len() {
            assert_eq!(HeldSeat::from_text(&text[..end]), None, "{end} bytes");
        }
    }

    #[test]
    fn a_damaged_text_is_no_seat() {
        let text = seat().to_text();
        let damaged = [
            text.replace("seat 1", "seat 2"),
            text.replacen("a5", "zz", 1),
            text.replace("ws://127.0.0.1:7420", ""),
            text.replace("ws://127.0.0.1:7420", "ws://127.0.0.1:7420 --flag"),
            text.replace("Miracle Maker", ""),
            text.replace("Miracle Maker", "Miracle\u{202e}Maker"),
            format!("{text}more"),
            text.replace('\n', "\r\n"),
            "\n".repeat(HeldSeat::MAX_TEXT_BYTES + 1),
        ];
        for text in damaged {
            assert_eq!(HeldSeat::from_text(&text), None, "{text:?}");
        }
    }

    #[test]
    fn a_seat_that_is_printed_does_not_tell_its_key() {
        assert!(!format!("{:?}", seat()).contains(&SeatKey([0xa5; 32]).to_hex()));
    }

    #[test]
    fn waits_double_up_to_the_longest_and_end() {
        let mut redials = Redials::TO_A_MATCH;
        let waits: Vec<u64> = std::iter::from_fn(|| redials.next_wait())
            .map(|wait| wait.nanos() / 1_000_000)
            .collect();
        assert_eq!(waits[..7], [100, 200, 400, 800, 1600, 3200, 4000]);
        assert_eq!(waits.len(), 40);
        assert!(waits[6..].iter().all(|&wait| wait == 4000));
        assert_eq!(redials.next_wait(), None);
        redials.answered();
        assert_eq!(redials.next_wait(), Some(redials.first_wait));
    }

    fn welcome(slot: Option<SlotId>, rejoin: SeatKey) -> ServerMsg {
        ServerMsg::Welcome {
            player_id: PlayerId(1),
            slot,
            tick_rate: 30,
            mode: TickMode::Realtime,
            rejoin,
        }
    }

    #[test]
    fn only_the_very_seat_is_left_for_good() {
        let (seat, slot) = (seat(), Some(SlotId::of::<0>()));
        let leave = FarewellStep::Say(ClientMsg::Match(MatchAction::Leave));
        assert_eq!(seat.farewell(&welcome(slot, seat.key())), leave);
        for other in [
            welcome(slot, SeatKey([0xaa; 32])),
            welcome(None, SeatKey([0; 32])),
            welcome(None, seat.key()),
        ] {
            assert_eq!(seat.farewell(&other), FarewellStep::Over, "{other:?}");
        }
    }

    #[test]
    fn a_farewell_is_said_again_only_while_the_seat_is_held() {
        let refused = |reason| seat().farewell(&ServerMsg::Refused { reason });
        assert_eq!(refused(RejectReason::SeatHeld), FarewellStep::AskAgain);
        assert_eq!(refused(RejectReason::NotAdmitted), FarewellStep::Over);
    }
}
