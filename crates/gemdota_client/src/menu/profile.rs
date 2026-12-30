//! What a player types and chooses among the services and the profiles, and what a service is asked for.
use super::{
    ClientError, DashboardOutcome, HostCommand, MenuStage,
    accounts::{
        Accounts, MAX_ADDRESS, MAX_SERVICE_NAME, PLAIN_SERVER, PlayedMatch, PlayedMode, Profile,
        Refusal, Service, is_address, is_service_name,
    },
    avatar::{self, Avatar},
};
use crate::Client;
use dotaoss_proto::RulePreset;
use gemdota_coordinator::{AvatarBytes, Command, Descriptor, Secret, Target};
use gemdota_draw::FilmPicture;
use gemdota_engine::api::{Instant, Outcome, Phase};
use gemdota_ui::{
    Image, LocalMoment, Locale, PlayerText,
    hud::HeroId,
    menu::{
        AccountsAction, MatchRow, ProfileForm, ProfileRow, ProfileTab, ProfileView, Removal,
        ServiceForm, ServiceRow, ServiceTypeRow,
    },
};

#[derive(Debug)]
struct ServiceDraft {
    /// The place of the service that it changes, if it is no new one.
    place: Option<usize>,
    service: Service,
    problem: Option<&'static str>,
    /// The names of the profiles that the problem is about.
    conflict: String,
}

struct ProfileDraft {
    place: Option<usize>,
    profile: Profile,
    password: Secret,
    new_password: Secret,
    problem: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Entry {
    Service(usize),
    Profile(usize),
}

/// The forms that are open beside the lists.
#[derive(Default)]
pub(super) struct Forms {
    service: Option<ServiceDraft>,
    profile: Option<ProfileDraft>,
    /// The entry whose removal was asked for once.
    leaving: Option<Entry>,
    notice: Option<&'static str>,
}

impl Forms {
    pub(super) fn set_notice(&mut self, token: &'static str) {
        self.notice = Some(token);
    }
}

/// What the page of the player shows, in the words of the menu.
pub(super) struct Shown {
    service_types: Vec<ServiceTypeRow>,
    services: Vec<ServiceRow>,
    profiles: Vec<ProfileRow>,
    matches: Vec<MatchRow>,
    avatar: Option<Image>,
}

fn named<'a>(nicknames: impl Iterator<Item = &'a str>) -> String {
    nicknames.collect::<Vec<_>>().join(", ")
}

fn hero_id(key: &str) -> Option<HeroId> {
    let hero = dotaoss_core::HEROES.iter().find(|hero| hero.key == key)?;
    HeroId::new(u32::from(hero.id.0) + 1)
}

impl Shown {
    pub(super) fn new(
        accounts: &Accounts,
        descriptors: &[&'static Descriptor],
        forms: &Forms,
        locale: &Locale,
        own_remote_avatar: Option<Image>,
    ) -> Result<Self, ClientError> {
        let removal = |entry: Entry, can_go: bool| match can_go {
            true if forms.leaving == Some(entry) => Removal::Asked,
            true => Removal::Offered,
            false => Removal::Refused,
        };
        let service_types: Vec<ServiceTypeRow> = descriptors
            .iter()
            .map(|desc| ServiceTypeRow {
                name: desc.id,
                offers: desc.offers,
            })
            .collect();
        let services = accounts.services().iter().enumerate();
        let services = services.map(|(place, service)| {
            let kind = descriptors
                .iter()
                .position(|desc| desc.id == service.kind.id);
            Ok(ServiceRow {
                name: PlayerText::new(&service.name)?,
                address: PlayerText::new(&service.address)?,
                kind: kind.unwrap_or(0),
                is_active: accounts.profile().service == place,
                removal: removal(
                    Entry::Service(place),
                    accounts.users(place).next().is_none(),
                ),
                users: PlayerText::new(&named(accounts.users(place)))?,
            })
        });
        let services = services.collect::<Result<Vec<_>, ClientError>>()?;
        let profiles = accounts.profiles().iter().enumerate();
        let profiles = profiles.map(|(place, profile)| {
            let login = (!profile.login.is_empty()).then(|| PlayerText::new(&profile.login));
            let local_avatar = profile.avatar.as_ref().and_then(|_| avatar::image(place));
            let is_active = accounts.active() == place;
            Ok(ProfileRow {
                nickname: PlayerText::new(&profile.nickname)?,
                login: login.transpose()?,
                service: PlayerText::new(&accounts.services()[profile.service].name)?,
                avatar: if is_active {
                    local_avatar.or_else(|| own_remote_avatar.clone())
                } else {
                    local_avatar
                },
                is_active,
                removal: removal(Entry::Profile(place), accounts.can_remove_profile()),
            })
        });
        let profiles: Vec<ProfileRow> = profiles.collect::<Result<_, ClientError>>()?;
        let played = accounts.profile().played.iter();
        let matches = played.filter_map(|played| {
            Some(MatchRow {
                hero: hero_id(&played.hero),
                is_won: played.is_won,
                ended: played.ended,
                seconds: played.seconds,
                mode: locale.token(played.mode.token()).ok()?,
            })
        });
        let avatar = profiles
            .get(accounts.active())
            .and_then(|profile| profile.avatar.clone());
        Ok(Self {
            service_types,
            matches: matches.collect(),
            avatar,
            services,
            profiles,
        })
    }

    pub(super) fn view<'a>(
        &'a self,
        forms: &'a Forms,
        tab: ProfileTab,
        accounts: &Accounts,
        descriptors: &[&'static Descriptor],
        is_signed_in: bool,
        own_ratings: [Option<i32>; 2],
    ) -> ProfileView<'a> {
        let service_form = forms.service.as_ref().map(|draft| ServiceForm {
            is_new: draft.place.is_none(),
            kind: descriptors
                .iter()
                .position(|desc| desc.id == draft.service.kind.id)
                .unwrap_or(0),
            name: &draft.service.name,
            address: &draft.service.address,
            problem: draft.problem,
            conflict: &draft.conflict,
        });
        let profile_form = forms.profile.as_ref().map(|draft| {
            let profile = &draft.profile;
            let account = accounts.services()[profile.service].kind.account;
            ProfileForm {
                is_new: draft.place.is_none(),
                service: profile.service,
                nickname: &profile.nickname,
                login: account.map(|_| profile.login.as_str()),
                passwords: account
                    .map(|_| [&draft.password, &draft.new_password].map(Secret::char_count)),
                has_avatar: account.is_some_and(|rules| rules.has_avatar),
                avatar: (profile.avatar.as_ref()).and_then(|_| avatar::image(avatar::FORM_CELL)),
                problem: draft.problem,
            }
        });
        ProfileView {
            tab,
            avatar: self.avatar.clone(),
            matches: &self.matches,
            service_types: &self.service_types,
            services: &self.services,
            service_form,
            profiles: &self.profiles,
            profile_form,
            is_signed_in,
            own_ratings,
            notice: forms.notice,
        }
    }
}

impl ProfileDraft {
    fn kind(&self, accounts: &Accounts) -> &'static Descriptor {
        accounts.services()[self.profile.service].kind
    }

    /// The line of the language about the first thing that the service would not take of who asks it for
    /// something.
    fn fault(&self, accounts: &Accounts) -> Option<&'static str> {
        let kind = self.kind(accounts);
        if !kind.nickname.accepts(&self.profile.nickname) {
            return Some(kind.nickname.fault);
        }
        let rule = kind
            .account
            .map(|account| account.login)
            .filter(|rule| !rule.accepts(&self.profile.login));
        rule.map(|rule| rule.fault)
    }

    fn secret(&self, accounts: &Accounts, typed: &Secret) -> Result<Secret, &'static str> {
        match self.kind(accounts).account.map(|account| account.password) {
            Some(rule) if rule.accepts(typed.expose()) => Ok(typed.clone()),
            Some(rule) => Err(rule.fault),
            None => Err("DotaOSS_Services_NotOffered"),
        }
    }
}

impl MenuStage {
    #[must_use]
    pub fn accounts(&self) -> &Accounts {
        &self.accounts
    }

    /// Go on with the services and the profiles that a process or a page before this one has kept.
    /// Nothing is taken of a text that is damaged.
    pub fn restore_accounts(&mut self, text: &str) -> bool {
        let known = Accounts::from_text(text, self.desk.descriptors());
        let is_known = known.is_some();
        if let Some(known) = known {
            self.accounts = known;
            self.prune_sessions();
            self.bump_dashboard_revision();
        }
        is_known
    }

    /// Have the host keep the services and the profiles as they are now.
    fn keep_accounts(&mut self) {
        let text = self.accounts.to_text();
        // The next start would drop what it cannot read, all of it, and it takes the place of what it can.
        if Accounts::from_text(&text, self.desk.descriptors()).as_ref() == Some(&self.accounts) {
            self.push_command(HostCommand::KeepAccounts(text));
        } else {
            tracing::error!("accounts are not kept: what is written of them cannot be read");
        }
        self.bump_dashboard_revision();
    }

    /// Write down a match that this player has just played to its end.
    pub(crate) fn remember_match(&mut self, played: PlayedMatch) {
        self.accounts.remember(played);
        self.keep_accounts();
    }

    /// The local time, for hosts that know it.
    pub fn set_local_clock(&mut self, clock: fn() -> LocalMoment) {
        self.local_clock = Some(clock);
    }

    pub(crate) fn local_time(&self) -> Option<LocalMoment> {
        self.local_clock.map(|clock| clock())
    }

    /// Every avatar that the menu shows, in one picture. Rebuilt incrementally only when a cell's
    /// avatar actually changes.
    pub(crate) fn avatars(&mut self) -> Option<FilmPicture> {
        let service = self.active_avatar_service_key();
        let has_local_own = self.accounts.profile().avatar.is_some();
        let me_player = self.logged_in_me.as_ref().map(|me| me.player);
        let profiles = self.accounts.profiles().iter().enumerate();
        let kept = profiles.filter_map(|(cell, profile)| Some((cell, profile.avatar.as_ref()?)));
        let draft = self.forms.profile.as_ref();
        let chosen =
            draft.and_then(|draft| Some((avatar::FORM_CELL, draft.profile.avatar.as_ref()?)));
        let remote = Self::collect_remote_sheet_avatars(
            service.as_ref(),
            has_local_own,
            me_player,
            &self.ladder,
            &self.avatar_cache,
        );
        self.avatar_sheet.sync(kept.chain(chosen).chain(remote))
    }

    /// Whether a form is open that takes a picture.
    #[must_use]
    pub fn wants_avatar(&self) -> bool {
        let draft = self.forms.profile.as_ref();
        draft.is_some_and(|draft| {
            draft
                .kind(&self.accounts)
                .account
                .is_some_and(|rules| rules.has_avatar)
        })
    }

    /// The host has read the picture that the player chose for an avatar.
    pub fn on_avatar_chosen(&mut self, bytes: &[u8]) {
        let accounts = &self.accounts;
        let draft = self.forms.profile.as_mut();
        if let Some(draft) = draft.filter(|draft| {
            draft
                .kind(accounts)
                .account
                .is_some_and(|rules| rules.has_avatar)
        }) {
            let avatar = Avatar::from_picture(bytes);
            draft.problem = avatar.is_none().then_some("DotaOSS_Accounts_BadAvatar");
            draft.profile.avatar = avatar.or(draft.profile.avatar.take());
            self.bump_dashboard_revision();
        }
    }

    /// The host cannot do what a service was asked for.
    pub fn on_service_unreachable(&mut self) {
        self.forms.notice = Some("DotaOSS_Accounts_Unreachable");
        self.bump_dashboard_revision();
    }

    fn ask_service(
        &mut self,
        at: Instant,
        phase: Phase,
        is_active_profile: bool,
        profile: &Profile,
        command: Command,
    ) -> DashboardOutcome {
        let svc = &self.accounts.services()[profile.service];
        let login = (!profile.login.is_empty()).then(|| profile.login.clone());
        let target = Target {
            kind: svc.kind,
            address: svc.address.clone(),
            login,
            nickname: profile.nickname.clone(),
        };
        self.submit_account_command(at, phase, is_active_profile, target, command)
    }

    /// What is typed in the field of that name, and how long it can get.
    pub(super) fn account_field(&mut self, name: &str) -> Option<(&mut String, usize)> {
        let accounts = &self.accounts;
        match name {
            "ServiceName" => {
                let draft = self.forms.service.as_mut()?;
                Some((&mut draft.service.name, MAX_SERVICE_NAME))
            }
            "ServiceAddress" => {
                let draft = self.forms.service.as_mut()?;
                Some((&mut draft.service.address, MAX_ADDRESS))
            }
            _ => {
                let draft = self.forms.profile.as_mut()?;
                let kind = draft.kind(accounts);
                match name {
                    "NicknameEntry" => Some((&mut draft.profile.nickname, kind.nickname.longest)),
                    "LoginEntry" => Some((&mut draft.profile.login, kind.account?.login.longest)),
                    "PasswordEntry" => {
                        Some((draft.password.expose_mut(), kind.account?.password.longest))
                    }
                    "NewPasswordEntry" => Some((
                        draft.new_password.expose_mut(),
                        kind.account?.password.longest,
                    )),
                    _ => None,
                }
            }
        }
    }

    /// Whether a form took the key: Escape closes it.
    pub(super) fn on_account_key(&mut self, code: &str, down: bool) -> bool {
        let is_up = self.view.shows_forms()
            && (self.forms.service.is_some() || self.forms.profile.is_some());
        let closes = is_up && code == "Escape";
        if closes && down {
            self.close_account_forms();
        }
        closes
    }

    /// What was typed does not outlive the page on which it was.
    pub(super) fn close_account_forms(&mut self) {
        self.forms = Forms::default();
        self.bump_dashboard_revision();
    }

    pub(super) fn on_accounts_action(
        &mut self,
        at: Instant,
        phase: Phase,
        action: AccountsAction,
    ) -> DashboardOutcome {
        let leaving = self.forms.leaving.take();
        self.forms.notice = None;
        let mut outcome = DashboardOutcome::None;
        match action {
            AccountsAction::AddService => self.open_service(None),
            AccountsAction::EditService(place) => self.open_service(Some(place.into())),
            AccountsAction::UseService(place) => {
                let place = usize::from(place);
                if place < self.accounts.services().len()
                    && self.accounts.profile().service != place
                {
                    let was_searching = self.searching.is_some();
                    let cancel_out = self.stop_searching(at);
                    if !matches!(cancel_out, DashboardOutcome::None) {
                        outcome = cancel_out;
                    } else if self.accounts.use_service(place) {
                        self.keep_accounts();
                        outcome = self.sync_primary_target(at, phase);
                        if matches!(outcome, DashboardOutcome::None) {
                            outcome = self.disconnect_search_connection(was_searching, phase);
                        }
                    }
                }
            }
            AccountsAction::RemoveService(place) => {
                let entry = Entry::Service(place.into());
                outcome = self.remove(at, phase, entry, leaving);
            }
            AccountsAction::ChooseServiceType(kind) => {
                let kind = self.desk.descriptors().get(usize::from(kind)).copied();
                if let Some((draft, kind)) = self.forms.service.as_mut().zip(kind) {
                    draft.service.kind = kind;
                    draft.problem = None;
                    draft.conflict.clear();
                }
            }
            AccountsAction::SaveService => outcome = self.save_service(at, phase),
            AccountsAction::CancelService => self.forms.service = None,
            AccountsAction::AddProfile => self.open_profile(None),
            AccountsAction::EditProfile(place) => self.open_profile(Some(place.into())),
            AccountsAction::UseProfile(place) => {
                let place = usize::from(place);
                let changes_target = self.accounts.profiles().get(place).is_some_and(|p| {
                    let cur = self.accounts.profile();
                    p.service != cur.service || p.login != cur.login
                });
                let was_searching = changes_target && self.searching.is_some();
                let cancel_out = if changes_target {
                    self.stop_searching(at)
                } else {
                    DashboardOutcome::None
                };
                if !matches!(cancel_out, DashboardOutcome::None) {
                    outcome = cancel_out;
                } else if self.accounts.use_profile(place) {
                    self.keep_accounts();
                    outcome = self.sync_primary_target(at, phase);
                    if matches!(outcome, DashboardOutcome::None) {
                        outcome = self.disconnect_search_connection(was_searching, phase);
                    }
                }
            }
            AccountsAction::RemoveProfile(place) => {
                let entry = Entry::Profile(place.into());
                outcome = self.remove(at, phase, entry, leaving);
            }
            AccountsAction::ChooseService(service) => {
                let service = usize::from(service);
                let is_there = service < self.accounts.services().len();
                if let Some(draft) = self.forms.profile.as_mut().filter(|_| is_there) {
                    draft.profile.service = service;
                    draft.problem = None;
                }
            }
            AccountsAction::ChooseAvatar => self.push_command(HostCommand::ChooseAvatar),
            AccountsAction::RemoveAvatar => {
                if let Some(draft) = &mut self.forms.profile {
                    draft.profile.avatar = None;
                }
            }
            AccountsAction::SaveProfile => outcome = self.save_profile(at, phase),
            AccountsAction::CancelProfile => self.forms.profile = None,
            AccountsAction::LogOut => {
                if self.logged_in_me.is_some() {
                    let profile = self.accounts.profile().clone();
                    outcome = self.ask_service(at, phase, true, &profile, Command::LogOut);
                }
            }
            AccountsAction::LogIn
            | AccountsAction::Register
            | AccountsAction::ChangePassword
            | AccountsAction::DeleteAccount => outcome = self.ask_about_account(at, phase, action),
        }
        self.bump_dashboard_revision();
        outcome
    }

    fn open_service(&mut self, place: Option<usize>) {
        let known = place.map(|place| self.accounts.services().get(place).cloned());
        let default_kind = self
            .desk
            .descriptors()
            .iter()
            .copied()
            .find(|desc| desc.account.is_some())
            .or_else(|| self.desk.descriptors().first().copied())
            .unwrap_or(&PLAIN_SERVER);
        let service = match known {
            Some(None) => return,
            Some(Some(known)) => known,
            None => Service {
                name: String::new(),
                address: String::new(),
                kind: default_kind,
            },
        };
        self.forms.service = Some(ServiceDraft {
            place,
            service,
            problem: None,
            conflict: String::new(),
        });
    }

    fn save_service(&mut self, at: Instant, phase: Phase) -> DashboardOutcome {
        let Some(draft) = &mut self.forms.service else {
            return DashboardOutcome::None;
        };
        draft.conflict.clear();
        let service = &mut draft.service;
        service.name = service.name.trim().to_owned();
        draft.problem = if !is_service_name(&service.name) {
            Some("DotaOSS_Services_Unnamed")
        } else if !is_address(&service.address) {
            Some("DotaOSS_Services_BadAddress")
        } else {
            None
        };
        if draft.problem.is_some() {
            return DashboardOutcome::None;
        }
        let service = service.clone();
        let saved = match draft.place {
            Some(place) => self.accounts.change_service(place, service),
            None if self.accounts.add_service(service) => Ok(()),
            None => Err(Refusal::NoRoom),
        };
        match saved {
            Ok(()) => {
                self.forms.service = None;
                self.keep_accounts();
                self.prune_sessions();
                self.sync_primary_target(at, phase)
            }
            Err(Refusal::NoRoom) => {
                draft.problem = Some("DotaOSS_Services_Full");
                DashboardOutcome::None
            }
            Err(Refusal::Fault { line, nicknames }) => {
                draft.problem = Some(line);
                draft.conflict = named(nicknames.iter().map(String::as_str));
                DashboardOutcome::None
            }
        }
    }

    fn open_profile(&mut self, place: Option<usize>) {
        let known = place.map(|place| self.accounts.profiles().get(place).cloned());
        let profile = match known {
            Some(None) => return,
            Some(Some(known)) => known,
            None => Profile::new(self.accounts.profile().service, ""),
        };
        self.forms.profile = Some(ProfileDraft {
            place,
            profile,
            password: Secret::default(),
            new_password: Secret::default(),
            problem: None,
        });
    }

    fn save_profile(&mut self, at: Instant, phase: Phase) -> DashboardOutcome {
        let Some(draft) = &mut self.forms.profile else {
            return DashboardOutcome::None;
        };
        let before = draft.place.map(|place| &self.accounts.profiles()[place]);
        let before = before.cloned();
        let profile = draft.profile.clone();
        let saved = match draft.place {
            Some(place) => self.accounts.change_profile(place, profile),
            None => self.accounts.add_profile(profile),
        };
        if let Err(refusal) = saved {
            draft.problem = Some(match refusal {
                Refusal::NoRoom => "DotaOSS_Accounts_Full",
                Refusal::Fault { line, .. } => line,
            });
            return DashboardOutcome::None;
        }
        let place = draft.place.unwrap_or(self.accounts.profiles().len() - 1);
        let profile = self.accounts.profiles()[place].clone();
        self.forms.profile = None;
        self.keep_accounts();
        self.prune_sessions();
        let mut outcome = self.sync_primary_target(at, phase);
        // The service has an account of whoever told a login, and is to know what is new.
        let known = before.filter(|before| before.service == profile.service);
        if let Some(before) = known.filter(|_| !profile.login.is_empty()) {
            let next = self.tell_service(at, phase, place, &before, profile);
            if !matches!(next, DashboardOutcome::None) {
                outcome = next;
            }
        }
        outcome
    }

    fn tell_service(
        &mut self,
        at: Instant,
        phase: Phase,
        place: usize,
        before: &Profile,
        profile: Profile,
    ) -> DashboardOutcome {
        let is_active = place == self.accounts.active();
        let mut outcome = DashboardOutcome::None;
        if profile.nickname != before.nickname {
            outcome = self.ask_service(
                at,
                phase,
                is_active,
                &profile,
                Command::ChangeNickname(profile.nickname.clone()),
            );
        }
        if profile.avatar != before.avatar {
            let command = match &profile.avatar {
                None => Some(Command::RemoveAvatar),
                Some(avatar) => AvatarBytes::new(avatar.png().to_vec()).map(Command::SetAvatar),
            };
            if let Some(command) = command {
                let next = self.ask_service(at, phase, is_active, &profile, command);
                if !matches!(next, DashboardOutcome::None) {
                    outcome = next;
                }
            }
        }
        outcome
    }

    fn ask_about_account(
        &mut self,
        at: Instant,
        phase: Phase,
        action: AccountsAction,
    ) -> DashboardOutcome {
        let accounts = &self.accounts;
        let Some(draft) = &mut self.forms.profile else {
            return DashboardOutcome::None;
        };
        let command = match draft.fault(accounts) {
            Some(fault) => Err(fault),
            None => draft
                .secret(accounts, &draft.password)
                .and_then(|password| {
                    let login = draft.profile.login.clone();
                    let nickname = draft.profile.nickname.clone();
                    Ok(match action {
                        AccountsAction::LogIn => Command::LogIn { login, password },
                        AccountsAction::Register => Command::Register {
                            login,
                            password,
                            nickname,
                        },
                        AccountsAction::ChangePassword => Command::ChangePassword {
                            current: password,
                            new: draft.secret(accounts, &draft.new_password)?,
                        },
                        _ => Command::DeleteAccount { password },
                    })
                }),
        };
        draft.problem = command.as_ref().err().copied();
        if let Ok(command) = command {
            draft.password = Secret::default();
            draft.new_password = Secret::default();
            let is_active = draft.place == Some(self.accounts.active());
            let profile = draft.profile.clone();
            return self.ask_service(at, phase, is_active, &profile, command);
        }
        DashboardOutcome::None
    }

    /// Nothing brings an entry back, so it goes when it is asked for a second time.
    fn remove(
        &mut self,
        at: Instant,
        phase: Phase,
        entry: Entry,
        asked: Option<Entry>,
    ) -> DashboardOutcome {
        if asked != Some(entry) {
            self.forms.leaving = Some(entry);
            return DashboardOutcome::None;
        }
        let is_gone = match entry {
            Entry::Service(place) => self.accounts.remove_service(place),
            Entry::Profile(place) => self.accounts.remove_profile(place),
        };
        if is_gone {
            // The places in the forms are those of the lists before.
            self.forms = Forms::default();
            self.keep_accounts();
            self.prune_sessions();
            return self.sync_primary_target(at, phase);
        }
        DashboardOutcome::None
    }
}

impl Client {
    /// Writes down a match that this player has just played to its end, once.
    pub(crate) fn follow_end(&mut self, at: Instant) {
        let snap = self.session.snapshot(at);
        let Phase::Ended(Outcome::Finished(winner)) = snap.phase else {
            self.is_end_noted = false;
            return;
        };
        if self.is_end_noted {
            return;
        }
        let (Some(frame), Some(seat)) = (&snap.frame, snap.authority.seat) else {
            return;
        };
        let mode = match frame.preset() {
            RulePreset::Default => PlayedMode::AllPick,
            RulePreset::SoloMid => PlayedMode::SoloMid,
            RulePreset::CaptainsMode => PlayedMode::CaptainsMode,
            // Nobody wins or loses where a hero is tried out.
            RulePreset::HeroDemo => return,
        };
        let player = frame.players().iter().find(|player| player.slot == seat);
        let hero = player.and_then(|player| dotaoss_core::hero_def(player.hero));
        let (Some(player), Some(hero), Some(ended)) = (player, hero, self.menu.local_time()) else {
            return;
        };
        let played = PlayedMatch {
            hero: hero.key.to_owned(),
            mode,
            is_won: player.team == winner,
            seconds: (frame.game_time().micros().max(0) / 1_000_000) as u32,
            ended,
        };
        self.is_end_noted = true;
        self.menu.remember_match(played);
    }
}
