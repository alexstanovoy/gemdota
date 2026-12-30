//! The profile: the matches played, in the page of the game that lists them, the services that matches
//! are looked for on, and who the player is there.
use super::{
    Controls,
    dashboard::{MenuAction, remove_by_class, text_panel},
    lobby::{by_class, type_in},
    markup::parse_layout_xml,
    remove,
};
use crate::{
    Document, Error, Image, LocKey, LocalMoment, Panel, PanelId, PlayerText, Stock, Ui, UiText,
    hud::HeroId,
    stock::{element, root},
};
use heatel::panorama::{Layout, Panel as Xml};

const PANES_XML: &str = include_str!("../../assets/menu/profile.xml");

/// How many services, profiles and matches there is room for.
pub const MAX_SERVICES: usize = 8;
pub const MAX_PROFILES: usize = 8;
pub const MAX_MATCHES: usize = 50;
/// How many types of services a player can choose from.
const MAX_SERVICE_TYPES: usize = 4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProfileTab {
    #[default]
    History,
    Services,
    Accounts,
}

/// A match that was played to its end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchRow {
    pub hero: Option<HeroId>,
    pub is_won: bool,
    pub ended: LocalMoment,
    pub seconds: u32,
    pub mode: LocKey,
}

/// A type of services: what it is called, and the line that tells what profiles have there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServiceTypeRow {
    pub name: &'static str,
    pub offers: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceRow {
    pub name: PlayerText,
    pub address: PlayerText,
    /// Its place among the types.
    pub kind: usize,
    pub is_active: bool,
    pub removal: Removal,
    /// The names of its profiles, for which it cannot be removed.
    pub users: PlayerText,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileRow {
    pub nickname: PlayerText,
    /// Nothing where the service knows no logins.
    pub login: Option<PlayerText>,
    pub service: PlayerText,
    pub avatar: Option<Image>,
    pub is_active: bool,
    pub removal: Removal,
}

/// Whether an entry can be removed. It is asked for twice, as nothing brings the entry back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Removal {
    /// Something needs the entry.
    #[default]
    Refused,
    Offered,
    Asked,
}

/// A service as far as it is filled in. What is wrong with it is a line of the language.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServiceForm<'a> {
    pub is_new: bool,
    pub kind: usize,
    pub name: &'a str,
    pub address: &'a str,
    pub problem: Option<&'static str>,
    /// The names of the profiles that the problem is about, if it is about any.
    pub conflict: &'a str,
}

/// A profile as far as it is filled in, with the fields that its service has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileForm<'a> {
    pub is_new: bool,
    /// The place of its service in the list.
    pub service: usize,
    pub nickname: &'a str,
    pub login: Option<&'a str>,
    /// How many letters the password has, and the one to take its place. The letters are not told.
    pub passwords: Option<[usize; 2]>,
    pub has_avatar: bool,
    pub avatar: Option<Image>,
    pub problem: Option<&'static str>,
}

#[derive(Clone, Debug, Default)]
pub struct ProfileView<'a> {
    pub tab: ProfileTab,
    /// The avatar of the player that is active.
    pub avatar: Option<Image>,
    pub matches: &'a [MatchRow],
    pub service_types: &'a [ServiceTypeRow],
    pub services: &'a [ServiceRow],
    pub service_form: Option<ServiceForm<'a>>,
    pub profiles: &'a [ProfileRow],
    pub profile_form: Option<ProfileForm<'a>>,
    /// Whether the active profile is currently signed in on its account service.
    pub is_signed_in: bool,
    /// Synced rated MMR per mode (`[SoloMid, AllPick]`) for the active signed-in profile.
    pub own_ratings: [Option<i32>; 2],
    /// What came of the last thing asked of a service, a line of the language.
    pub notice: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountsAction {
    AddService,
    UseService(u8),
    EditService(u8),
    RemoveService(u8),
    ChooseServiceType(u8),
    SaveService,
    CancelService,
    AddProfile,
    UseProfile(u8),
    EditProfile(u8),
    RemoveProfile(u8),
    ChooseService(u8),
    ChooseAvatar,
    RemoveAvatar,
    SaveProfile,
    CancelProfile,
    LogIn,
    LogOut,
    Register,
    ChangePassword,
    DeleteAccount,
}

const TABS: [(ProfileTab, &str, &str, &str); 3] = [
    (
        ProfileTab::History,
        "HistoryTab",
        "RecentGames",
        "#DOTA_Profile_History_MatchHistoryTab",
    ),
    (
        ProfileTab::Services,
        "ServicesTab",
        "ProfileServices",
        "#DotaOSS_Profile_Services",
    ),
    (
        ProfileTab::Accounts,
        "AccountsTab",
        "ProfileAccounts",
        "#DotaOSS_Profile_Accounts",
    ),
];
/// The ratings that a player has, by the names of their modes.
const RATINGS: [(&str, &str); 2] = [
    ("RatingSoloMid", "#DotaOSS_Mode_SoloMid"),
    ("RatingAllPick", "#DotaOSS_Mode_AllPick"),
];

pub(super) fn snippet(layout: &Layout, name: &str) -> Result<Xml, Error> {
    let found = layout.snippets.iter().find(|snippet| snippet.name == name);
    let found = found.ok_or_else(|| Error::MissingSnippet(name.into()))?;
    Ok(found.panel.clone())
}

/// So many panels made from a snippet, each with its number after `prefix` for a name.
pub(super) fn rows(template: &Xml, prefix: &str, count: usize) -> impl Iterator<Item = Xml> {
    (0..count).map(move |n| Xml {
        id: Some(format!("{prefix}{n}")),
        ..template.clone()
    })
}

/// The stock page of the match history. The tables that it has beside are of the game's own service. In
/// their place are the services and the accounts.
pub(super) fn register(stock: &mut Stock<'_>, doc: &mut Document) -> Result<(), Error> {
    let mut panes = parse_layout_xml(PANES_XML)?;
    let service = snippet(&panes, "ServiceRow")?;
    let profile = snippet(&panes, "ProfileRow")?;
    let tree = root(&mut panes)?;
    for (list, filled) in [
        ("ServiceRows", rows(&service, "Service", MAX_SERVICES)),
        ("ProfileRows", rows(&profile, "Profile", MAX_PROFILES)),
    ] {
        element(tree, list)?.children.extend(filled);
    }
    let choice = text_panel("TabButton", None, &["TabItem"], None);
    for (list, filled) in [
        (
            "ServiceTypes",
            rows(&choice, "ServiceType", MAX_SERVICE_TYPES),
        ),
        (
            "ProfileServiceChoices",
            rows(&choice, "ServiceChoice", MAX_SERVICES),
        ),
    ] {
        element(tree, list)?.children.extend(filled);
    }

    let mut page = stock.layout("DOTAProfileHeroStatsPage")?;
    let mut recent_game = snippet(&page, "RecentGame")?;
    remove(&mut recent_game, &["FacetInfo"]);
    page.styles.append(&mut panes.styles);
    let tree = root(&mut page)?;
    // It is the page of whoever plays here.
    tree.classes.push("LocalUser".into());
    remove(
        tree,
        &[
            "ShowcaseBackgroundContainer",
            "RankBadge",
            "BattleCupVictoryIcon",
            "ProfileNickname",
            "UserRichPresence",
            "RankConfidenceContainer",
            "RecentGamesOptionsButton",
            "RecentGamesOptionsContainer",
            "HeroStatsGrid",
            "TeammateStats",
            "LoadMore",
            "LoadingMore",
            "AllHeroChallengeBanner",
            "DotaPlusStatsBanner",
        ],
    );
    remove_by_class(tree, &["LoadingSpinnerPanel"]);
    // The badge of the rank made it as high as the header, and the avatar takes its height from it.
    let identity = by_class(tree, "HeaderNameContainer")?;
    identity.classes.push("FullHeight".into());
    set_tabs(tree)?;
    set_ratings(tree)?;
    let table = element(tree, "RecentGamesTable")?;
    let notice = text_panel(
        "Label",
        Some("HistoryNotice"),
        &["Hint", "Spaced", "Inset"],
        Some("#DotaOSS_Profile_NoMatches"),
    );
    table.children.push(notice);
    table
        .children
        .extend(rows(&recent_game, "Match", MAX_MATCHES));
    let panes = panes.root.take().ok_or(Error::NoRoot)?;
    element(tree, "StatsContents")?.children.push(panes);
    doc.register(page)
}

fn set_tabs(page: &mut Xml) -> Result<(), Error> {
    let stock_tabs = [
        "MatchHistoryTabButton",
        "HeroStatsTabButton",
        "TeammatesTabButton",
    ];
    for (stock_tab, (_, name, _, text)) in stock_tabs.into_iter().zip(TABS) {
        let tab = element(page, stock_tab)?;
        tab.id = Some(name.into());
        tab.attributes.clear();
        tab.children = vec![text_panel("Label", None, &[], Some(text))];
    }
    Ok(())
}

/// The game has one rating in the corner. There is one for each mode here.
fn set_ratings(page: &mut Xml) -> Result<(), Error> {
    let corner = element(page, "MMRContainer")?;
    corner.classes = vec!["LeftRightFlow".into()];
    let value = corner.children.first().ok_or(Error::NoRoot)?;
    let ratings = RATINGS.map(|(name, mode)| {
        let mut rating = value.clone();
        rating.id = Some(name.into());
        rating
            .children
            .iter_mut()
            .for_each(|child| child.attributes.clear());
        rating.children = vec![
            text_panel("Label", Some("MMRValue"), &["MMRTBD", "MMRValue"], None),
            text_panel("Label", Some("MMRLabel"), &[], Some(mode)),
        ];
        rating
    });
    corner.children = ratings.into();
    Ok(())
}

/// Where the picture of the avatar with this name is: in the template of the stock widget, and often under
/// the same name.
pub(super) fn avatar_image(ui: &Ui, scope: PanelId, name: &str) -> Result<PanelId, Error> {
    let find = |scope: PanelId, kind: &str, name: &str| {
        let is_it = |panel: &&Panel| panel.kind == kind && panel.name.as_deref() == Some(name);
        let found = ui.descendants(scope)?.iter().find(is_it);
        let found = found.ok_or_else(|| Error::MissingPanel(name.into()))?;
        Ok(found.id)
    };
    find(
        find(scope, "DOTAAvatarImage", name)?,
        "Image",
        "AvatarImage",
    )
}

pub(super) struct ProfilePanels {
    page: PanelId,
    avatar: PanelId,
    rating_values: [PanelId; 2],
    tabs: [(ProfileTab, PanelId, PanelId); 3],
    notice: PanelId,
    matches: Vec<PanelId>,
    services: Vec<PanelId>,
    service_types: Vec<PanelId>,
    service_form: PanelId,
    profiles: Vec<PanelId>,
    profile_avatars: Vec<PanelId>,
    avatar_preview: PanelId,
    service_choices: Vec<PanelId>,
    profile_form: PanelId,
    accounts_notice: PanelId,
}

fn numbered(ui: &Ui, page: PanelId, prefix: &str, count: usize) -> Result<Vec<PanelId>, Error> {
    let found = (0..count).map(|n| ui.resolve(page, &format!("{prefix}{n}")));
    found.collect()
}

impl ProfilePanels {
    pub(super) fn find(
        ui: &mut Ui,
        controls: &mut Controls<MenuAction>,
        page: PanelId,
    ) -> Result<Self, Error> {
        let mut tabs = [(ProfileTab::History, page, page); 3];
        for (found, (tab, button, pane, _)) in tabs.iter_mut().zip(TABS) {
            let button = ui.resolve(page, button)?;
            controls.bind(ui, button, MenuAction::ProfileTab(tab), 0)?;
            *found = (tab, button, ui.resolve(page, pane)?);
        }
        let profiles = numbered(ui, page, "Profile", MAX_PROFILES)?;
        let avatars = profiles.iter().map(|&row| avatar_image(ui, row, "Avatar"));
        let rating_values = [
            ui.resolve(ui.resolve(page, RATINGS[0].0)?, "MMRValue")?,
            ui.resolve(ui.resolve(page, RATINGS[1].0)?, "MMRValue")?,
        ];
        let panels = Self {
            page,
            avatar: avatar_image(ui, page, "AvatarImage")?,
            rating_values,
            profile_avatars: avatars.collect::<Result<_, _>>()?,
            avatar_preview: avatar_image(ui, page, "AvatarPreview")?,
            tabs,
            notice: ui.resolve(page, "HistoryNotice")?,
            matches: numbered(ui, page, "Match", MAX_MATCHES)?,
            services: numbered(ui, page, "Service", MAX_SERVICES)?,
            service_types: numbered(ui, page, "ServiceType", MAX_SERVICE_TYPES)?,
            service_form: ui.resolve(page, "ServiceForm")?,
            profiles,
            service_choices: numbered(ui, page, "ServiceChoice", MAX_SERVICES)?,
            profile_form: ui.resolve(page, "ProfileForm")?,
            accounts_notice: ui.resolve(page, "AccountsNotice")?,
        };
        panels.bind_controls(ui, controls)?;
        Ok(panels)
    }

    fn bind_controls(&self, ui: &mut Ui, controls: &mut Controls<MenuAction>) -> Result<(), Error> {
        let mut bind =
            |ui: &mut Ui, panel, action| controls.bind(ui, panel, MenuAction::Accounts(action), 0);
        for (name, action) in [
            ("AddService", AccountsAction::AddService),
            ("SaveService", AccountsAction::SaveService),
            ("CancelService", AccountsAction::CancelService),
            ("AddProfile", AccountsAction::AddProfile),
            ("ChooseAvatar", AccountsAction::ChooseAvatar),
            ("RemoveAvatar", AccountsAction::RemoveAvatar),
            ("SaveProfile", AccountsAction::SaveProfile),
            ("CancelProfile", AccountsAction::CancelProfile),
            ("EnterAccount", AccountsAction::LogIn),
            ("LogOutAccount", AccountsAction::LogOut),
            ("Register", AccountsAction::Register),
            ("ChangePassword", AccountsAction::ChangePassword),
            ("DeleteAccount", AccountsAction::DeleteAccount),
        ] {
            let button = ui.resolve(self.page, name)?;
            bind(ui, button, action)?;
        }
        type OfRow = fn(u8) -> AccountsAction;
        let entries: [(&Vec<PanelId>, [OfRow; 3]); 2] = [
            (
                &self.services,
                [
                    AccountsAction::UseService,
                    AccountsAction::EditService,
                    AccountsAction::RemoveService,
                ],
            ),
            (
                &self.profiles,
                [
                    AccountsAction::UseProfile,
                    AccountsAction::EditProfile,
                    AccountsAction::RemoveProfile,
                ],
            ),
        ];
        for (rows, actions) in entries {
            for (n, &row) in rows.iter().enumerate() {
                for (name, action) in ["Use", "Edit", "Remove"].into_iter().zip(actions) {
                    let button = ui.resolve(row, name)?;
                    bind(ui, button, action(n as u8))?;
                }
            }
        }
        for (n, &choice) in self.service_types.iter().enumerate() {
            bind(ui, choice, AccountsAction::ChooseServiceType(n as u8))?;
        }
        for (n, &choice) in self.service_choices.iter().enumerate() {
            bind(ui, choice, AccountsAction::ChooseService(n as u8))?;
        }
        Ok(())
    }

    pub(super) fn bind(
        &self,
        ui: &mut Ui,
        view: &ProfileView<'_>,
        player: &PlayerText,
        hero: impl Fn(HeroId) -> Option<(LocKey, Option<Image>)>,
    ) -> Result<(), Error> {
        for (tab, button, pane) in self.tabs {
            ui.set_selected(button, tab == view.tab)?;
            ui.set_visible(pane, tab == view.tab)?;
        }
        let name = ui.resolve(self.page, "ProfileName")?;
        ui.native_text(name, Some(UiText::Player(player.clone())))?;
        ui.bind_image(self.avatar, view.avatar.clone())?;
        let tbd = ui.token("ranked_mmr_tbd")?;
        for (&panel, rating) in self.rating_values.iter().zip(view.own_ratings) {
            ui.toggle(panel, "MMRTBD", rating.is_none())?;
            let text = match rating {
                Some(value) => PlayerText::new(&value.to_string()).ok().map(UiText::Player),
                None => Some(UiText::Token(tbd.clone())),
            };
            ui.native_text(panel, text)?;
        }
        self.bind_matches(ui, view.matches, hero)?;
        self.bind_services(ui, view)?;
        self.bind_profiles(ui, view)
    }

    fn bind_matches(
        &self,
        ui: &mut Ui,
        matches: &[MatchRow],
        hero: impl Fn(HeroId) -> Option<(LocKey, Option<Image>)>,
    ) -> Result<(), Error> {
        ui.set_visible(self.notice, matches.is_empty())?;
        for (n, &row) in self.matches.iter().enumerate() {
            let played = matches.get(n);
            ui.set_visible(row, played.is_some())?;
            let Some(played) = played else {
                continue;
            };
            for (class, is_set) in [
                ("Odd", n % 2 == 0),
                ("Even", n % 2 == 1),
                ("Won", played.is_won),
                ("Lost", !played.is_won),
            ] {
                ui.toggle(row, class, is_set)?;
            }
            let icon = ui.resolve(row, "HeroIcon")?;
            let (name, portrait) = played.hero.and_then(&hero).unzip();
            let key = name.as_ref().map(LocKey::as_str);
            ui.bind_hero_image(icon, key, portrait.flatten())?;
            let unknown = UiText::Player(PlayerText::default());
            ui.string(
                row,
                "hero_name",
                name.clone().map_or(unknown, UiText::Token),
            )?;
            let result = if played.is_won { "win" } else { "loss" };
            let result = ui.token(&format!("dota_profile_recent_game_result_{result}"))?;
            ui.string(row, "result", UiText::Token(result))?;
            ui.set_moment(row, "timestamp", played.ended)?;
            let seconds = i32::try_from(played.seconds).unwrap_or(i32::MAX);
            ui.set_duration(row, "duration", seconds)?;
            ui.string(row, "game_type", UiText::Token(played.mode.clone()))?;
        }
        Ok(())
    }

    fn bind_services(&self, ui: &mut Ui, view: &ProfileView<'_>) -> Result<(), Error> {
        for (n, &row) in self.services.iter().enumerate() {
            let service = view.services.get(n);
            ui.set_visible(row, service.is_some())?;
            let Some(service) = service else {
                continue;
            };
            let kind = view.service_types.get(service.kind);
            let kind = PlayerText::new(kind.map_or("", |kind| kind.name))?;
            for (field, text) in [
                ("name", &service.name),
                ("address", &service.address),
                ("kind", &kind),
            ] {
                ui.string(row, field, UiText::Player(text.clone()))?;
            }
            ui.string(row, "users", UiText::Player(service.users.clone()))?;
            bind_entry(ui, row, service.is_active, service.removal)?;
        }
        let add = ui.resolve(self.page, "AddService")?;
        ui.set_enabled(add, view.services.len() < MAX_SERVICES)?;
        ui.set_visible(self.service_form, view.service_form.is_some())?;
        let Some(form) = &view.service_form else {
            return Ok(());
        };
        let form_panel = self.service_form;
        bind_title(ui, form_panel, "ServiceFormTitle", "Services", form.is_new)?;
        for (n, &choice) in self.service_types.iter().enumerate() {
            let kind = view.service_types.get(n);
            ui.set_visible(choice, kind.is_some())?;
            ui.set_selected(choice, form.kind == n)?;
            if let Some(kind) = kind {
                let name = PlayerText::new(kind.name)?;
                ui.native_text(choice, Some(UiText::Player(name)))?;
            }
        }
        let offers = view.service_types.get(form.kind).map(|kind| kind.offers);
        bind_line(ui, form_panel, "ServiceOffers", offers)?;
        for (field, text) in [("ServiceName", form.name), ("ServiceAddress", form.address)] {
            let field = ui.resolve(form_panel, field)?;
            type_in(ui, field, text)?;
        }
        bind_line(ui, form_panel, "ServiceProblem", form.problem)?;
        let conflict = ui.resolve(form_panel, "ServiceConflict")?;
        ui.set_visible(conflict, !form.conflict.is_empty())?;
        let names = PlayerText::new(form.conflict)?;
        ui.string(conflict, "names", UiText::Player(names))
    }

    fn bind_profiles(&self, ui: &mut Ui, view: &ProfileView<'_>) -> Result<(), Error> {
        for (n, &row) in self.profiles.iter().enumerate() {
            let profile = view.profiles.get(n);
            ui.set_visible(row, profile.is_some())?;
            let Some(profile) = profile else {
                continue;
            };
            let login = profile.login.clone().unwrap_or_default();
            for (field, text) in [
                ("name", &profile.nickname),
                ("login", &login),
                ("service", &profile.service),
            ] {
                ui.string(row, field, UiText::Player(text.clone()))?;
            }
            let line = ui.resolve(row, "Login")?;
            ui.set_visible(line, !login.as_str().is_empty())?;
            ui.bind_image(self.profile_avatars[n], profile.avatar.clone())?;
            bind_entry(ui, row, profile.is_active, profile.removal)?;
        }
        let add = ui.resolve(self.page, "AddProfile")?;
        ui.set_enabled(add, view.profiles.len() < MAX_PROFILES)?;
        let log_out = ui.resolve(self.page, "LogOutAccount")?;
        ui.set_visible(log_out, view.is_signed_in)?;
        let notice = view.notice.map(|line| ui.token(line)).transpose()?;
        ui.set_visible(self.accounts_notice, notice.is_some())?;
        ui.native_text(self.accounts_notice, notice.map(UiText::Token))?;
        ui.set_visible(self.profile_form, view.profile_form.is_some())?;
        match &view.profile_form {
            Some(form) => self.bind_profile_form(ui, form, view.services),
            None => Ok(()),
        }
    }

    fn bind_profile_form(
        &self,
        ui: &mut Ui,
        form: &ProfileForm<'_>,
        services: &[ServiceRow],
    ) -> Result<(), Error> {
        let form_panel = self.profile_form;
        bind_title(ui, form_panel, "ProfileFormTitle", "Accounts", form.is_new)?;
        for (n, &choice) in self.service_choices.iter().enumerate() {
            let service = services.get(n);
            ui.set_visible(choice, service.is_some())?;
            ui.set_selected(choice, form.service == n)?;
            let name = service.map(|service| UiText::Player(service.name.clone()));
            ui.native_text(choice, name)?;
        }
        for (field, is_there) in [
            ("AvatarField", form.has_avatar),
            ("LoginField", form.login.is_some()),
            ("PasswordFields", form.passwords.is_some()),
        ] {
            let field = ui.resolve(form_panel, field)?;
            ui.set_visible(field, is_there)?;
        }
        ui.bind_image(self.avatar_preview, form.avatar.clone())?;
        let remove = ui.resolve(form_panel, "RemoveAvatar")?;
        ui.set_enabled(remove, form.avatar.is_some())?;
        let hidden = |length: usize| "\u{25cf}".repeat(length);
        let [password, new_password] = form.passwords.unwrap_or_default().map(hidden);
        for (field, text) in [
            ("NicknameEntry", form.nickname),
            ("LoginEntry", form.login.unwrap_or_default()),
            ("PasswordEntry", &password),
            ("NewPasswordEntry", &new_password),
        ] {
            let field = ui.resolve(form_panel, field)?;
            type_in(ui, field, text)?;
        }
        bind_line(ui, form_panel, "ProfileProblem", form.problem)
    }
}

/// What the rows of both lists have: which entry is used, and whether it can go.
fn bind_entry(ui: &mut Ui, row: PanelId, is_active: bool, removal: Removal) -> Result<(), Error> {
    let chosen = ui.resolve(row, "Use")?;
    ui.set_selected(chosen, is_active)?;
    let remove = ui.resolve(row, "Remove")?;
    ui.set_enabled(remove, removal != Removal::Refused)?;
    let reason = ui.resolve(row, "Reason")?;
    ui.set_visible(reason, removal == Removal::Refused)?;
    ui.toggle(remove, "Danger", removal == Removal::Asked)?;
    let caption = if removal == Removal::Asked {
        "DotaOSS_Form_Confirm"
    } else {
        "DOTA_Remove"
    };
    let caption = ui.token(caption)?;
    ui.native_text(remove, Some(UiText::Token(caption)))
}

fn bind_title(
    ui: &mut Ui,
    form: PanelId,
    label: &str,
    list: &str,
    is_new: bool,
) -> Result<(), Error> {
    let what = if is_new { "Add" } else { "Edit" };
    bind_line(ui, form, label, Some(&format!("DotaOSS_{list}_{what}")))
}

/// Tell a line of the language, or nothing.
fn bind_line(ui: &mut Ui, form: PanelId, label: &str, line: Option<&str>) -> Result<(), Error> {
    let label = ui.resolve(form, label)?;
    let line = line.map(|line| ui.token(line)).transpose()?;
    ui.set_visible(label, line.is_some())?;
    ui.native_text(label, line.map(UiText::Token))
}
