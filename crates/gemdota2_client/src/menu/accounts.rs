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

/// There is a profile at least, and each has a service.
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
            profiles: vec![Profile::new(0, "Player")],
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
        let known = self.profiles.iter().position(|one| one.service == service);
        if known.is_none() {
            let rule = self.services[service].kind.capabilities().nickname;
            let nickname = &self.profile().nickname;
            let nickname = if rule.admits(nickname) {
                nickname
            } else {
                "Player"
            };
            if !self.add_profile(Profile::new(service, nickname)) {
                return false;
            }
        }
        self.active = known.unwrap_or(self.profiles.len() - 1);
        true
    }

    pub fn add_service(&mut self, service: Service) -> bool {
        let has_room = self.services.len() < MAX_SERVICES;
        if has_room {
            self.services.push(service);
        }
        has_room
    }

    /// What its profiles have that a service of another type does not know is let go of.
    pub fn change_service(&mut self, place: usize, service: Service) -> bool {
        let Some(known) = self.services.get_mut(place) else {
            return false;
        };
        let knows = service.kind.capabilities();
        *known = service;
        for profile in &mut self.profiles {
            if profile.service == place {
                if knows.login.is_none() {
                    profile.login.clear();
                }
                profile.avatar.take_if(|_| !knows.has_avatar);
            }
        }
        true
    }

    /// A service that a profile is of stays.
    #[must_use]
    pub fn can_remove_service(&self, place: usize) -> bool {
        self.profiles.iter().all(|profile| profile.service != place)
    }

    pub fn remove_service(&mut self, place: usize) -> bool {
        if place >= self.services.len() || !self.can_remove_service(place) {
            return false;
        }
        self.services.remove(place);
        for profile in &mut self.profiles {
            profile.service -= usize::from(profile.service > place);
        }
        true
    }

    pub fn add_profile(&mut self, profile: Profile) -> bool {
        let has_room = self.profiles.len() < MAX_PROFILES && profile.service < self.services.len();
        if has_room {
            self.profiles.push(profile);
        }
        has_room
    }

    pub fn change_profile(&mut self, place: usize, change: impl FnOnce(&mut Profile)) -> bool {
        let known = self.profiles.get_mut(place);
        known.map(change).is_some()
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

    /// Play on this server under this name, as the command line asks for. What is not among the entries
    /// yet is added while there is room, and nothing of a player's own is changed for it. A name that no
    /// server takes is left out: the player keeps the one they have.
    pub fn aim_at(&mut self, address: &str, nickname: &str) {
        if !is_address(address) {
            return;
        }
        let rule = ServiceType::Dotaoss.capabilities().nickname;
        let known = self.profile().nickname.clone();
        let nickname = if rule.admits(nickname) {
            nickname
        } else {
            &known
        };
        // Nobody has made anything of the entries that come with the game.
        if *self == Self::default() {
            self.services.clear();
            self.profiles.clear();
        }
        let known = self.services.iter().position(|one| one.address == address);
        let is_added = known.is_none()
            && self.add_service(Service {
                name: address.chars().take(MAX_SERVICE_NAME).collect(),
                address: address.to_owned(),
                kind: ServiceType::Dotaoss,
            });
        let Some(service) = known.or(is_added.then(|| self.services.len() - 1)) else {
            return;
        };
        let is_there =
            |profile: &Profile| profile.service == service && profile.nickname == nickname;
        let known = self.profiles.iter().position(is_there);
        let is_added = known.is_none() && self.add_profile(Profile::new(service, nickname));
        if let Some(profile) = known.or(is_added.then(|| self.profiles.len() - 1)) {
            self.active = profile;
        }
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
                let service: usize = service.parse().ok()?;
                let knows = self.services.get(service)?.kind.capabilities();
                let is_login = login.is_empty() || knows.login?.admits(login);
                if !is_login || !knows.nickname.admits(nickname) {
                    return None;
                }
                let profile = Profile {
                    login: login.to_owned(),
                    ..Profile::new(service, nickname)
                };
                self.add_profile(profile).then_some(())
            }
            ["avatar", digits] => {
                let avatar = Avatar::from_picture(&from_digits(digits)?)?;
                self.profiles.last_mut()?.avatar = Some(avatar);
                Some(())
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
