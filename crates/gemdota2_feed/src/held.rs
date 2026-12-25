//! What a player keeps of a match that goes on without them, to take their seat back: at once when the
//! connection breaks, and later as another process or a page that was loaded again.
use crate::WIRE_BUILD_ID;
use dotaoss_proto::{
    ClientMsg, CodecError, MatchAction, Role, SeatKey, WIRE_PREAMBLE_MAGIC, encode_frame_to_vec,
    encode_preamble,
};
use gemdota2_engine::api::Duration;

/// The first line of a seat that was written down. Another version of it is another line.
const FORMAT: &str = "dotaoss-seat 1";
/// The longest address, which is that of a host name with some room for its scheme and port.
const MAX_ADDRESS_BYTES: usize = 300;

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
    /// The longest text of a seat. A host reads no more than this of what it kept.
    pub const MAX_TEXT_BYTES: usize = 512;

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

    /// All that is said on a connection which only gives the seat up, so that nobody waits for its
    /// player.
    pub fn farewell(&self) -> Result<[Vec<u8>; 3], CodecError> {
        let hello = ClientMsg::hello(Role::Player, self.name.clone(), Some(self.key));
        Ok([
            encode_preamble(WIRE_PREAMBLE_MAGIC, WIRE_BUILD_ID).to_vec(),
            encode_frame_to_vec(&hello)?,
            encode_frame_to_vec(&ClientMsg::Match(MatchAction::Leave))?,
        ])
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

/// When to dial again after a connection broke, on a page.
///
/// A native client leaves that to `dotaoss_client::Redial`, which a page does not have. A test holds
/// this to the same numbers, so that a player waits as long on either.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Redials {
    spent: u32,
}

impl Redials {
    /// Attempts after one break before giving up.
    pub const ATTEMPTS: u32 = 40;
    /// The wait before the first attempt. Each that fails doubles it.
    pub const FIRST_WAIT: Duration = Duration::from_nanos(100_000_000);
    pub const LONGEST_WAIT: Duration = Duration::from_nanos(4_000_000_000);

    /// How long to wait before the next attempt. Nothing once all are spent.
    pub fn next_wait(&mut self) -> Option<Duration> {
        if self.spent == Self::ATTEMPTS {
            return None;
        }
        let doubled = Self::FIRST_WAIT.nanos() << self.spent.min(16);
        self.spent += 1;
        Some(Duration::from_nanos(
            doubled.min(Self::LONGEST_WAIT.nanos()),
        ))
    }

    /// A server has answered, so that the next break begins anew.
    pub fn answered(&mut self) {
        self.spent = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let mut redials = Redials::default();
        let waits: Vec<u64> = std::iter::from_fn(|| redials.next_wait())
            .map(|wait| wait.nanos() / 1_000_000)
            .collect();
        assert_eq!(waits[..7], [100, 200, 400, 800, 1600, 3200, 4000]);
        assert_eq!(waits.len(), Redials::ATTEMPTS as usize);
        assert!(waits[6..].iter().all(|&wait| wait == 4000));
        assert_eq!(redials.next_wait(), None);
        redials.answered();
        assert_eq!(redials.next_wait(), Some(Redials::FIRST_WAIT));
    }
}
