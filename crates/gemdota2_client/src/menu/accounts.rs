//! The services on which a player looks for matches, and who the player is on each of them.
use super::avatar::Avatar;
use gemdota2_ui::{
    LocalMoment,
    menu::{MAX_MATCHES, MAX_PROFILES, MAX_SERVICES},
};

/// The longest name of a service, and the longest address of one.
pub(super) const MAX_SERVICE_NAME: usize = 40;
pub(super) const MAX_ADDRESS: usize = 128;
/// The first line of what is kept. Another number is of a build that kept something else.
const HEADER: &str = "gemdota2 accounts 1";
/// What a player is called who has no name that a service takes. Every type of service takes this one.
const NOBODY: &str = "Player";
/// Far more than all entries take.
pub const MAX_KEPT_BYTES: usize = 2 << 20;

/// What a service speaks, which is what a player can do there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ServiceType {
    /// A server of matches. It knows a player by a name and nothing else.
    #[default]
    Dotaoss,
    /// A matchmaking service with accounts.
    Radovid,
}

/// What the profiles of a service have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    pub nickname: TextRule,
    pub login: Option<TextRule>,
    pub password: Option<TextRule>,
    pub has_avatar: bool,
}

/// Which texts a service takes, and which line of the language says so.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextRule {
    /// In bytes.
    length: [usize; 2],
    letters: Letters,
    pub fault: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Letters {
    /// What a server announces to others.
    Announced,
    /// Letters, digits and underscores.
    Word,
    /// Those without capitals.
    LowerWord,
    Any,
}

impl TextRule {
    #[must_use]
    pub fn admits(&self, text: &str) -> bool {
        let [shortest, longest] = self.length;
        let is_word = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
        (shortest..=longest).contains(&text.len())
            && match self.letters {
                Letters::Announced => dotaoss_core::name_fault(text).is_none(),
                Letters::Word => text.bytes().all(is_word),
                Letters::LowerWord => {
                    let is_lower = |byte: u8| is_word(byte) && !byte.is_ascii_uppercase();
                    text.bytes().all(is_lower)
                }
                Letters::Any => true,
            }
    }

    #[must_use]
    pub fn longest(&self) -> usize {
        self.length[1]
    }
}

impl ServiceType {
    pub const ALL: [Self; 2] = [Self::Dotaoss, Self::Radovid];

    /// What the menu calls it, and what stands for it where it is kept.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Dotaoss => "dotaoss",
            Self::Radovid => "radovid",
        }
    }

    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }

    #[must_use]
    pub const fn capabilities(self) -> Capabilities {
        match self {
            Self::Dotaoss => Capabilities {
                nickname: TextRule {
                    length: [1, dotaoss_core::rules::MAX_ANNOUNCED_NAME_BYTES],
                    letters: Letters::Announced,
                    fault: "DotaOSS_Accounts_BadServerNickname",
                },
                login: None,
                password: None,
                has_avatar: false,
            },
            Self::Radovid => Capabilities {
                nickname: TextRule {
                    length: [3, 20],
                    letters: Letters::Word,
                    fault: "DotaOSS_Accounts_BadNickname",
                },
                login: Some(TextRule {
                    length: [3, 20],
                    letters: Letters::LowerWord,
                    fault: "DotaOSS_Accounts_BadLogin",
                }),
                password: Some(TextRule {
                    length: [8, 128],
                    letters: Letters::Any,
                    fault: "DotaOSS_Accounts_BadPassword",
                }),
                has_avatar: true,
            },
        }
    }

    /// The line of the language that tells what its profiles have.
    pub(super) const fn offers(self) -> &'static str {
        match self {
            Self::Dotaoss => "DotaOSS_Services_OffersName",
            Self::Radovid => "DotaOSS_Services_OffersAccount",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Service {
    pub name: String,
    pub address: String,
    pub kind: ServiceType,
}

/// A match that was played to its end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayedMatch {
    /// The key of the hero, such as `npc_dota_hero_axe`, which outlives its number.
    pub hero: String,
    pub mode: PlayedMode,
    pub is_won: bool,
    pub seconds: u32,
    pub ended: LocalMoment,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlayedMode {
    #[default]
    AllPick,
    SoloMid,
    CaptainsMode,
}

impl PlayedMode {
    const ALL: [Self; 3] = [Self::AllPick, Self::SoloMid, Self::CaptainsMode];

    /// The line of the language with its name.
    pub(super) const fn token(self) -> &'static str {
        match self {
            Self::AllPick => "DotaOSS_Mode_AllPick",
            Self::SoloMid => "DotaOSS_Mode_SoloMid",
            Self::CaptainsMode => "game_mode_2",
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::AllPick => "all_pick",
            Self::SoloMid => "solo_mid",
            Self::CaptainsMode => "captains_mode",
        }
    }
}

/// Who the player is on one service.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    /// The place of its service among [`Accounts::services`].
    pub service: usize,
    pub nickname: String,
    /// Empty where the service knows no logins, and before one is told.
    pub login: String,
    pub avatar: Option<Avatar>,
    /// The latest first.
    pub played: Vec<PlayedMatch>,
}

impl Profile {
    pub(super) fn new(service: usize, nickname: &str) -> Self {
        Self {
            service,
            nickname: nickname.to_owned(),
            login: String::new(),
            avatar: None,
            played: Vec::new(),
        }
    }
}

impl Service {
    /// The profile as this service has it, at its `place` among the services. What the service does not know
    /// is let go of. This is the only way onto a service: whatever comes through it can be read again.
    fn admit(&self, place: usize, mut profile: Profile) -> Result<Profile, &'static str> {
        let knows = self.kind.capabilities();
        if !knows.nickname.admits(&profile.nickname) {
            return Err(knows.nickname.fault);
        }
        match knows.login {
            None => profile.login.clear(),
            Some(rule) if !profile.login.is_empty() && !rule.admits(&profile.login) => {
                return Err(rule.fault);
            }
            Some(_) => {}
        }
        profile.avatar.take_if(|_| !knows.has_avatar);
        profile.service = place;
        Ok(profile)
    }
}

/// Why something is not taken among the accounts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// There is no such entry, or no room for another.
    NoRoom,
    /// A service of this type does not take what the profiles of these names have.
    Fault {
        line: &'static str,
        nicknames: Vec<String>,
    },
}

/// There is a profile at least, and each has a service that takes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Accounts {
    services: Vec<Service>,
    profiles: Vec<Profile>,
    active: usize,
}

impl Default for Accounts {
    fn default() -> Self {
        Self {
            services: vec![Service {
                name: "Local server".into(),
                address: "127.0.0.1:7420".into(),
                kind: ServiceType::Dotaoss,
            }],
            profiles: vec![Profile::new(0, NOBODY)],
            active: 0,
        }
    }
}

pub(super) fn is_service_name(name: &str) -> bool {
    !name.trim().is_empty()
        && name.chars().count() <= MAX_SERVICE_NAME
        && !name.contains(char::is_control)
}

pub(super) fn is_address(address: &str) -> bool {
    let is_odd = |letter: char| letter.is_control() || letter.is_whitespace();
    !address.is_empty() && address.len() <= MAX_ADDRESS && !address.contains(is_odd)
}

impl Accounts {
    #[must_use]
    pub fn services(&self) -> &[Service] {
        &self.services
    }

    #[must_use]
    pub fn profiles(&self) -> &[Profile] {
        &self.profiles
    }

    /// The place of the profile that plays.
    #[must_use]
    pub fn active(&self) -> usize {
        self.active
    }

    #[must_use]
    pub fn profile(&self) -> &Profile {
        &self.profiles[self.active]
    }

    /// The service on which matches are looked for: that of the profile that plays.
    #[must_use]
    pub fn service(&self) -> &Service {
        &self.services[self.profile().service]
    }

    /// Play as this profile from now on.
    pub fn use_profile(&mut self, profile: usize) -> bool {
        let is_new = profile < self.profiles.len() && profile != self.active;
        if is_new {
            self.active = profile;
        }
        is_new
    }

    /// Look for matches on this service from now on, as the first profile that is there. If none is, one
    /// comes that is called as the player is now, where the service takes that name.
    pub fn use_service(&mut self, service: usize) -> bool {
        if service >= self.services.len() || self.profile().service == service {
            return false;
        }
        let nickname = self.profile().nickname.clone();
        let known = self.profiles.iter().position(|one| one.service == service);
        let used = known.or_else(|| self.add_named(service, &[&nickname, NOBODY]));
        self.active = used.unwrap_or(self.active);
        used.is_some()
    }

    /// Adds a profile of the first of these names that the service takes, and tells its place.
    fn add_named(&mut self, service: usize, nicknames: &[&str]) -> Option<usize> {
        let mut added = nicknames.iter().map(|name| Profile::new(service, name));
        added
            .any(|profile| self.add_profile(profile).is_ok())
            .then(|| self.profiles.len() - 1)
    }

    pub fn add_service(&mut self, service: Service) -> bool {
        let has_room = self.services.len() < MAX_SERVICES;
        if has_room {
            self.services.push(service);
        }
        has_room
    }

    /// What its profiles have that a service of another type does not know is let go of. If it does not take
    /// one of them, nothing is changed.
    pub fn change_service(&mut self, place: usize, service: Service) -> Result<(), Refusal> {
        if place >= self.services.len() {
            return Err(Refusal::NoRoom);
        }
        let mut profiles = self.profiles.clone();
        let mut refused: Option<(&'static str, Vec<String>)> = None;
        for profile in profiles.iter_mut().filter(|one| one.service == place) {
            match service.admit(place, profile.clone()) {
                Ok(admitted) => *profile = admitted,
                Err(line) => {
                    let (_, nicknames) = refused.get_or_insert((line, Vec::new()));
                    nicknames.push(profile.nickname.clone());
                }
            }
        }
        if let Some((line, nicknames)) = refused {
            return Err(Refusal::Fault { line, nicknames });
        }
        self.services[place] = service;
        self.profiles = profiles;
        Ok(())
    }

    /// The names of the profiles of a service, which stays while it has any.
    pub fn users(&self, place: usize) -> impl Iterator<Item = &str> {
        let users = self.profiles.iter().filter(move |one| one.service == place);
        users.map(|profile| profile.nickname.as_str())
    }

    pub fn remove_service(&mut self, place: usize) -> bool {
        if place >= self.services.len() || self.users(place).next().is_some() {
            return false;
        }
        self.services.remove(place);
        for profile in &mut self.profiles {
            profile.service -= usize::from(profile.service > place);
        }
        true
    }

    pub fn add_profile(&mut self, profile: Profile) -> Result<(), Refusal> {
        if self.profiles.len() >= MAX_PROFILES {
            return Err(Refusal::NoRoom);
        }
        let admitted = self.admitted(profile)?;
        self.profiles.push(admitted);
        Ok(())
    }

    /// The matches played stay as they are.
    pub fn change_profile(&mut self, place: usize, profile: Profile) -> Result<(), Refusal> {
        let admitted = self.admitted(profile)?;
        let known = self.profiles.get_mut(place).ok_or(Refusal::NoRoom)?;
        let played = std::mem::take(&mut known.played);
        *known = Profile { played, ..admitted };
        Ok(())
    }

    fn admitted(&self, profile: Profile) -> Result<Profile, Refusal> {
        let place = profile.service;
        let service = self.services.get(place).ok_or(Refusal::NoRoom)?;
        let nickname = profile.nickname.clone();
        let admitted = service.admit(place, profile);
        admitted.map_err(|line| Refusal::Fault {
            line,
            nicknames: vec![nickname],
        })
    }

    /// The last one stays, as somebody has to play.
    #[must_use]
    pub fn can_remove_profile(&self) -> bool {
        self.profiles.len() > 1
    }

    pub fn remove_profile(&mut self, place: usize) -> bool {
        if place >= self.profiles.len() || !self.can_remove_profile() {
            return false;
        }
        self.profiles.remove(place);
        self.active -= usize::from(self.active > place);
        self.active = self.active.min(self.profiles.len() - 1);
        true
    }

    /// Write down a match of the profile that plays.
    pub fn remember(&mut self, played: PlayedMatch) {
        let list = &mut self.profiles[self.active].played;
        list.insert(0, played);
        list.truncate(MAX_MATCHES);
    }

    /// Play on this service under this name, as the command line asks for. What is not among the entries
    /// yet is added while there is room, and nothing of a player's own is changed for it. A name that the
    /// service does not take is left out: the player keeps the one they have, or the one they have there.
    pub fn aim_at(&mut self, address: &str, nickname: &str) {
        if !is_address(address) {
            return;
        }
        let known = self.profile().nickname.clone();
        // Nobody has made anything of the entries that come with the game.
        if *self == Self::default() {
            self.services.clear();
            self.profiles.clear();
        }
        let place = self.services.iter().position(|one| one.address == address);
        let is_added = place.is_none()
            && self.add_service(Service {
                name: address.chars().take(MAX_SERVICE_NAME).collect(),
                address: address.to_owned(),
                kind: ServiceType::Dotaoss,
            });
        let Some(service) = place.or(is_added.then(|| self.services.len() - 1)) else {
            return;
        };
        let rule = self.services[service].kind.capabilities().nickname;
        let wanted = [nickname, &known]
            .into_iter()
            .find(|name| rule.admits(name));
        let is_there = |profile: &Profile| {
            profile.service == service && wanted.is_none_or(|name| profile.nickname == name)
        };
        let there = self.profiles.iter().position(is_there);
        let used = there.or_else(|| self.add_named(service, &[wanted.unwrap_or(NOBODY)]));
        self.active = used.unwrap_or(self.active);
    }

    /// All of it as lines of text, to be kept by the host. No password is in it, as none is known.
    #[must_use]
    pub fn to_text(&self) -> String {
        let mut text = format!("{HEADER}\n");
        for Service {
            name,
            address,
            kind,
        } in &self.services
        {
            line(&mut text, &["service", kind.name(), name, address]);
        }
        for profile in &self.profiles {
            let service = profile.service.to_string();
            let Profile {
                nickname, login, ..
            } = profile;
            line(&mut text, &["profile", &service, nickname, login]);
            if let Some(avatar) = &profile.avatar {
                let digits: String = avatar
                    .png()
                    .iter()
                    .flat_map(|byte| [byte >> 4, byte & 0xf])
                    .filter_map(|digit| char::from_digit(u32::from(digit), 16))
                    .collect();
                line(&mut text, &["avatar", &digits]);
            }
            for played in &profile.played {
                write_match(&mut text, played);
            }
        }
        line(&mut text, &["active", &self.active.to_string()]);
        text
    }

    /// What [`Self::to_text`] wrote. Nothing of a text that is damaged is taken.
    #[must_use]
    pub fn from_text(text: &str) -> Option<Self> {
        let mut lines = (text.len() <= MAX_KEPT_BYTES).then(|| text.lines())?;
        if lines.next()? != HEADER {
            return None;
        }
        let mut read = Self {
            services: Vec::new(),
            profiles: Vec::new(),
            active: usize::MAX,
        };
        for line in lines {
            let fields: Vec<&str> = line.split('\t').collect();
            read.read_line(&fields)?;
        }
        (read.active < read.profiles.len()).then_some(read)
    }

    fn read_line(&mut self, fields: &[&str]) -> Option<()> {
        match *fields {
            ["service", kind, name, address] => {
                let service = Service {
                    name: is_service_name(name).then(|| name.to_owned())?,
                    address: is_address(address).then(|| address.to_owned())?,
                    kind: ServiceType::from_name(kind)?,
                };
                self.add_service(service).then_some(())
            }
            ["profile", service, nickname, login] => {
                let profile = Profile {
                    login: login.to_owned(),
                    ..Profile::new(service.parse().ok()?, nickname)
                };
                let is_told = !login.is_empty();
                self.add_profile(profile).ok()?;
                // Of what was written nothing is let go.
                (is_told != self.profiles.last()?.login.is_empty()).then_some(())
            }
            ["avatar", digits] => {
                let place = self.profiles.len().checked_sub(1)?;
                let avatar = Avatar::from_picture(&from_digits(digits)?);
                let mut profile = self.profiles[place].clone();
                profile.avatar = Some(avatar?);
                self.change_profile(place, profile).ok()?;
                self.profiles[place].avatar.is_some().then_some(())
            }
            ["match", ..] => {
                let played = &mut self.profiles.last_mut()?.played;
                played.push(read_match(fields)?);
                (played.len() <= MAX_MATCHES).then_some(())
            }
            ["active", active] => {
                self.active = active.parse().ok()?;
                Some(())
            }
            _ => None,
        }
    }
}

fn line(text: &mut String, fields: &[&str]) {
    text.push_str(&fields.join("\t"));
    text.push('\n');
}

fn write_match(text: &mut String, played: &PlayedMatch) {
    let LocalMoment {
        year,
        month,
        day,
        hour,
        minute,
    } = played.ended;
    let result = if played.is_won { "won" } else { "lost" };
    let numbers = [
        played.seconds,
        year.into(),
        month.into(),
        day.into(),
        hour.into(),
        minute.into(),
    ];
    let numbers = numbers.map(|number| number.to_string()).join(" ");
    let fields = ["match", &played.hero, played.mode.name(), result, &numbers];
    line(text, &fields);
}

fn read_match(fields: &[&str]) -> Option<PlayedMatch> {
    let [_, hero, mode, result, numbers] = *fields else {
        return None;
    };
    let is_key = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_';
    let is_hero = (1..=64).contains(&hero.len()) && hero.bytes().all(is_key);
    let mut numbers = numbers.split(' ').map(str::parse::<u32>);
    let mut next = |least: u32, most: u32| {
        let number = numbers.next()?.ok()?;
        (least..=most).contains(&number).then_some(number)
    };
    let seconds = next(0, i32::MAX.cast_unsigned())?;
    let ended = LocalMoment {
        year: next(1970, 9999)? as u16,
        month: next(1, 12)? as u8,
        day: next(1, 31)? as u8,
        hour: next(0, 23)? as u8,
        minute: next(0, 59)? as u8,
    };
    Some(PlayedMatch {
        hero: is_hero.then(|| hero.to_owned())?,
        mode: PlayedMode::ALL.into_iter().find(|one| one.name() == mode)?,
        is_won: match result {
            "won" => true,
            "lost" => false,
            _ => return None,
        },
        seconds,
        ended,
    })
}

fn from_digits(digits: &str) -> Option<Vec<u8>> {
    let (pairs, rest) = digits.as_bytes().as_chunks::<2>();
    let digit = |byte: u8| (byte as char).to_digit(16);
    let bytes = pairs
        .iter()
        .map(|&[high, low]| Some((digit(high)? * 16 + digit(low)?) as u8));
    rest.is_empty().then(|| bytes.collect())?
}

#[cfg(test)]
mod tests {
    use super::*;

    const ADDRESSES: [&str; 2] = ["10.0.0.7:7420", "play.example.org:7070"];
    /// One that every type takes, and some that only a server does.
    const NICKNAMES: [&str; 5] = [
        "Midnight",
        "ab",
        "with space",
        "a_name_of_more_than_20",
        "Ночь",
    ];

    /// What the next start makes of it.
    fn read_again(accounts: &Accounts) -> Option<Accounts> {
        Accounts::from_text(&accounts.to_text())
    }

    /// A service of each of the two types, with a profile on the first one.
    fn of_types([first, second]: [ServiceType; 2], nickname: &str) -> Option<Accounts> {
        let [here, there] = ADDRESSES;
        Accounts::from_text(&format!(
            "{HEADER}\nservice\t{}\tHere\t{here}\nservice\t{}\tThere\t{there}\n\
             profile\t0\t{nickname}\t\nactive\t0\n",
            first.name(),
            second.name(),
        ))
    }

    fn pairs() -> impl Iterator<Item = [ServiceType; 2]> {
        let all = ServiceType::ALL.into_iter();
        all.flat_map(|first| ServiceType::ALL.map(|second| [first, second]))
    }

    /// Every pair of types with every name that the first of them takes.
    fn starts() -> Vec<([ServiceType; 2], &'static str, Accounts)> {
        let starts: Vec<_> = pairs()
            .flat_map(|types| NICKNAMES.map(|nickname| (types, nickname)))
            .filter_map(|(types, nickname)| Some((types, nickname, of_types(types, nickname)?)))
            .collect();
        assert_eq!(starts.len(), 2 * NICKNAMES.len() + 2);
        starts
    }

    #[test]
    fn a_profile_comes_only_onto_a_service_that_takes_its_name() {
        type Way = fn(&mut Accounts, ServiceType) -> Result<(), Refusal>;
        let ways: [(&str, Way); 3] = [
            (
                "its service becomes one of another type",
                |accounts, kind| {
                    let service = Service {
                        kind,
                        ..accounts.services()[0].clone()
                    };
                    accounts.change_service(0, service)
                },
            ),
            ("it moves to the other service", |accounts, _| {
                let service = 1;
                let profile = accounts.profile().clone();
                accounts.change_profile(0, Profile { service, ..profile })
            }),
            ("another one of that name comes there", |accounts, _| {
                accounts.add_profile(Profile::new(1, &accounts.profile().nickname.clone()))
            }),
        ];
        for (types, nickname, start) in starts() {
            let rule = types[1].capabilities().nickname;
            for (way, go) in ways {
                let mut accounts = start.clone();
                let went = go(&mut accounts, types[1]);
                let context = format!("{nickname}, {types:?}: {way}");
                if rule.admits(nickname) {
                    assert_eq!(went, Ok(()), "{context}");
                    let is_there = accounts.users(1).any(|name| name == nickname);
                    let is_turned = accounts.services()[0].kind == types[1];
                    assert!(is_there || is_turned, "{context}");
                } else {
                    let nicknames = vec![nickname.to_owned()];
                    let line = rule.fault;
                    let refusal = Refusal::Fault { line, nicknames };
                    assert_eq!(went, Err(refusal), "{context}");
                    assert_eq!(accounts, start, "{context}: nothing has changed");
                }
                assert_eq!(read_again(&accounts), Some(accounts), "{context}");
            }
        }
    }

    #[test]
    fn whoever_goes_to_a_service_has_a_name_there_that_it_takes() {
        type Way = fn(&mut Accounts, &str);
        let ways: [(&str, Way); 2] = [
            ("it is used", |accounts, _| {
                assert!(accounts.use_service(1));
            }),
            ("the command line asks for it", |accounts, nickname| {
                accounts.aim_at(ADDRESSES[1], nickname);
            }),
        ];
        for (types, nickname, start) in starts() {
            let is_taken = types[1].capabilities().nickname.admits(nickname);
            let wanted = if is_taken { nickname } else { NOBODY };
            for (way, go) in ways {
                let mut accounts = start.clone();
                go(&mut accounts, nickname);
                let context = format!("{nickname}, {types:?}: {way}");
                let shown = (accounts.service(), accounts.profile().nickname.as_str());
                assert_eq!(shown, (&start.services()[1], wanted), "{context}");
                assert_eq!(accounts.profiles()[0], start.profiles()[0], "{context}");
                assert_eq!(read_again(&accounts), Some(accounts), "{context}");
            }
        }
    }

    /// A name that the service of the command line does not take must not make a second nobody there.
    #[test]
    fn a_command_line_with_an_unusable_name_plays_as_who_is_there() {
        let types = [ServiceType::Dotaoss, ServiceType::Radovid];
        let mut accounts = of_types(types, "ab").expect("a whole text");
        assert_eq!(accounts.add_profile(Profile::new(1, "June")), Ok(()));
        accounts.aim_at(ADDRESSES[1], "with space");
        assert_eq!(accounts.profile().nickname, "June");
        assert_eq!(accounts.profiles().len(), 2);
    }

    #[test]
    fn a_change_of_type_names_all_whom_the_service_would_not_take() {
        let types = [ServiceType::Dotaoss; 2];
        let mut accounts = of_types(types, "ab").expect("a whole text");
        for nickname in ["June", "with space"] {
            assert_eq!(accounts.add_profile(Profile::new(0, nickname)), Ok(()));
        }
        let before = accounts.clone();
        let service = Service {
            kind: ServiceType::Radovid,
            ..accounts.services()[0].clone()
        };
        let refusal = Refusal::Fault {
            line: ServiceType::Radovid.capabilities().nickname.fault,
            nicknames: ["ab", "with space"].map(str::to_owned).to_vec(),
        };
        assert_eq!(accounts.change_service(0, service), Err(refusal));
        assert_eq!(accounts, before);
    }

    #[test]
    fn a_change_of_type_lets_go_of_what_the_service_does_not_know() {
        let types = [ServiceType::Radovid; 2];
        let mut accounts = of_types(types, "Midnight").expect("a whole text");
        let profile = Profile {
            login: "midnight_01".into(),
            ..accounts.profile().clone()
        };
        assert_eq!(accounts.change_profile(0, profile), Ok(()));
        let service = Service {
            kind: ServiceType::Dotaoss,
            ..accounts.services()[0].clone()
        };
        assert_eq!(accounts.change_service(0, service), Ok(()));
        assert_eq!(accounts.profile().login, "");
        assert_eq!(read_again(&accounts), Some(accounts));
    }

    /// Nobody of ours writes these, and whoever does loses nothing silently: the text is refused.
    #[test]
    fn a_profile_that_its_service_does_not_take_is_not_read() {
        let types = [ServiceType::Radovid, ServiceType::Dotaoss];
        assert_eq!(of_types(types, "ab"), None);
        let text = of_types(types, "Midnight").expect("a whole text").to_text();
        let with_login = text.replace(
            "profile\t0\tMidnight\t",
            "profile\t1\tMidnight\tmidnight_01",
        );
        assert_eq!(Accounts::from_text(&with_login), None);
    }
}
