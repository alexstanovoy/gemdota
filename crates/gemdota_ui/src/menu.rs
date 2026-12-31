//! Stock screen composition and Rust commands. State changes are supplied by
//! the engine. Activations carry the revision of the displayed controls.
mod boot_loading;
mod dashboard;
mod lobby;
pub(crate) mod markup;
mod pick;
mod player_card;
mod profile;
mod ready_check;
mod settings;
mod watch;
use crate::{ActionId, Error, PanelId, Target, Ui};
pub use boot_loading::{BootLoading, Progress as LoadingProgress};
pub use dashboard::{
    ActiveMatchDock, Dashboard, DashboardState, DemoMap, DemoMenu, HERO_ABILITY_SLOTS,
    LadderFilter, LadderRow, MAX_LADDER_ROWS, MenuAction, MenuPage, QueueCard,
};
use heatel::panorama::Panel as Xml;
pub use lobby::{
    DirectConnect, LOBBY_MAPS, LOBBY_MODES, LOCAL_SERVER, Lobby, LobbyBrowser, LobbyButton,
    LobbyChoice, LobbyForm, LobbyPassword, LobbyPasswordPrompt, LobbyRow, LobbySummary,
    MAX_LOBBY_ROWS, SERVICE_SERVER, Seat, ServiceRoom,
};
pub use pick::{
    Attribute, Availability, CaptainsDraftView, DraftStage, Hero, HeroFilter, HeroInspectStats,
    HeroPick, HeroRole, PickAction, PickSlot, PickView,
};
pub use player_card::{MAX_PLAYER_CARD_RATINGS, PlayerCardView, PlayerRatingRow};
pub use profile::{
    AccountsAction, MAX_MATCHES, MAX_PROFILES, MAX_SERVICES, MatchRow, ProfileForm, ProfileRow,
    ProfileTab, ProfileView, Removal, ServiceForm, ServiceRow, ServiceTypeRow,
};
pub use ready_check::{MatchOffer, ReadyCheck, ReadyCheckAction};
pub use settings::{Amount, Field, FieldKind, ResetScope, SettingAction, SettingValue, Settings};
pub use watch::{MAX_RECORDINGS, RecordingRow};

struct Controls<A>(Vec<(PanelId, A)>);

impl<A: Copy + Eq> Controls<A> {
    fn new() -> Self {
        Self(Vec::new())
    }
    fn bind(&mut self, ui: &mut Ui, panel: PanelId, action: A, revision: u64) -> Result<(), Error> {
        let index = if let Some(n) = self.0.iter().position(|(id, _)| *id == panel) {
            self.0[n].1 = action;
            n
        } else {
            self.0.push((panel, action));
            self.0.len() - 1
        };
        ui.bind_action(panel, Some(ActionId::new(index as u32, revision)))
    }

    fn resolve(&self, ui: &Ui, target: Target) -> Option<A> {
        let &(id, action) = self.0.get(target.action?.key() as usize)?;
        (target.panel == id && ui.is_current(target)).then_some(action)
    }
}

fn keep(node: &mut Xml, children: &[&str]) {
    node.children.retain(|child| {
        child
            .id
            .as_deref()
            .is_some_and(|name| children.contains(&name))
    });
}

/// Canonical localized hero display sort key shared by `DOTAHeroGridNew` attribute columns
/// and `DOTAHeroPageNewV2` Previous/Next navigation so both resolve identical ordering.
pub(super) fn hero_sort_key(locale: &crate::Locale, key: &crate::LocKey) -> String {
    locale.get(key).unwrap_or(key.as_str()).to_lowercase()
}
fn remove(node: &mut Xml, children: &[&str]) {
    node.children.retain(|child| {
        !child
            .id
            .as_deref()
            .is_some_and(|name| children.contains(&name))
    });
    for child in &mut node.children {
        remove(child, children);
    }
}
