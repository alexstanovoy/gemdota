//! Public player profile card modal built from shared dashboard card and table classes.
use super::{
    Controls,
    dashboard::{MenuAction, text_panel},
    profile::avatar_image,
};
use crate::{Error, Image, PanelId, PlayerText, Ui, UiText};
use heatel::panorama::Panel as Xml;

/// Maximum per-mode rated rows displayed inside a public player profile card.
pub const MAX_PLAYER_CARD_RATINGS: usize = 4;

/// One rated game-mode standing displayed inside [`PlayerCardView`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayerRatingRow {
    /// Localization token naming the game mode (e.g. `DotaOSS_Mode_SoloMid`).
    pub mode_token: &'static str,
    /// 1-based ladder rank, or `0` if unranked on the leaderboard.
    pub rank: u32,
    pub rating: i32,
    pub confidence: i32,
    pub games: u32,
    pub wins: u32,
    pub losses: u32,
}

/// Public profile modal data shown when inspecting a player from the Ladder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayerCardView<'a> {
    pub nickname: PlayerText,
    pub avatar: Option<Image>,
    pub ratings: &'a [PlayerRatingRow],
    pub is_loading: bool,
    /// Localization token describing a coordinator error, if profile lookup failed.
    pub error: Option<&'static str>,
}

struct RatingRowPanels {
    row: PanelId,
    mode: PanelId,
    rank: PanelId,
    rating: PanelId,
    confidence: PanelId,
    games: PanelId,
    record: PanelId,
}

pub(super) struct PlayerCardPanels {
    host: PanelId,
    dialog: PanelId,
    avatar: PanelId,
    name: PanelId,
    status: PanelId,
    table: PanelId,
    rows: Vec<RatingRowPanels>,
    unranked: PanelId,
}

fn panel_box(id: Option<&str>, classes: &[&str], children: Vec<Xml>) -> Xml {
    Xml {
        kind: "Panel".into(),
        id: id.map(str::to_owned),
        classes: classes.iter().map(|s| (*s).to_owned()).collect(),
        attributes: Vec::new(),
        children,
    }
}

fn ratings_table_header_xml() -> Xml {
    panel_box(
        None,
        &["TableHeader"],
        vec![
            text_panel(
                "Label",
                None,
                &["Grow"],
                Some("#DotaOSS_PlayerCard_Col_Mode"),
            ),
            text_panel(
                "Label",
                None,
                &["RankCell"],
                Some("#DotaOSS_Ladder_Col_Rank"),
            ),
            text_panel(
                "Label",
                None,
                &["RatingCell"],
                Some("#DotaOSS_Ladder_Col_Rating"),
            ),
            text_panel(
                "Label",
                None,
                &["ConfidenceCell"],
                Some("#DotaOSS_Ladder_Col_Confidence"),
            ),
            text_panel(
                "Label",
                None,
                &["GamesCell"],
                Some("#DotaOSS_Ladder_Col_Games"),
            ),
            text_panel(
                "Label",
                None,
                &["RecordCell"],
                Some("#DotaOSS_Ladder_Col_Record"),
            ),
        ],
    )
}

fn ratings_table_xml() -> Xml {
    let mut children = Vec::with_capacity(1 + MAX_PLAYER_CARD_RATINGS);
    children.push(ratings_table_header_xml());
    for idx in 0..MAX_PLAYER_CARD_RATINGS {
        let row_classes: &[&str] = if idx % 2 == 1 {
            &["TableRow", "Alternate"]
        } else {
            &["TableRow"]
        };
        children.push(panel_box(
            Some(&format!("PlayerCardRating{idx}")),
            row_classes,
            vec![
                text_panel("Label", Some("Mode"), &["Grow"], None),
                text_panel(
                    "Label",
                    Some("Rank"),
                    &["Number", "Rating", "RankCell"],
                    None,
                ),
                text_panel(
                    "Label",
                    Some("Rating"),
                    &["Number", "Rating", "RatingCell"],
                    None,
                ),
                text_panel(
                    "Label",
                    Some("Confidence"),
                    &["Number", "ConfidenceCell"],
                    None,
                ),
                text_panel("Label", Some("Games"), &["Number", "GamesCell"], None),
                text_panel("Label", Some("Record"), &["Number", "RecordCell"], None),
            ],
        ));
    }
    panel_box(
        Some("PlayerCardRatingsTable"),
        &["Column", "Spaced"],
        children,
    )
}

/// Builds the centered `#PlayerCardHost` popup overlay mounted alongside Dashboard dialogs.
pub(super) fn host_xml() -> Xml {
    let avatar = Xml {
        kind: "DOTAAvatarImage".into(),
        id: Some("PlayerCardAvatar".into()),
        classes: vec!["SquareAvatar".into(), "Large".into()],
        ..Xml::default()
    };
    let identity = panel_box(
        None,
        &["Column", "Grow", "EntryText", "Inset"],
        vec![
            text_panel("Label", Some("PlayerCardName"), &["SectionTitle"], None),
            text_panel("Label", Some("PlayerCardStatus"), &["Hint"], None),
        ],
    );
    let header = panel_box(None, &["Row"], vec![avatar, identity]);
    let footer = panel_box(
        None,
        &["Row", "CardFooter"],
        vec![text_panel(
            "TextButton",
            Some("ClosePlayerCard"),
            &["ButtonBevel", "FormAction"],
            Some("#DOTA_Close"),
        )],
    );
    let dialog = panel_box(
        Some("PlayerCardDialog"),
        &["PopupPanel", "DashboardCard", "Column", "Hidden"],
        vec![
            header,
            panel_box(None, &["Divider", "Spaced"], Vec::new()),
            text_panel(
                "Label",
                None,
                &["Caption", "Spaced"],
                Some("#DotaOSS_PlayerCard_Ratings"),
            ),
            ratings_table_xml(),
            text_panel(
                "Label",
                Some("PlayerCardUnranked"),
                &["Hint", "Spaced"],
                Some("#DotaOSS_PlayerCard_Unranked"),
            ),
            footer,
        ],
    );
    Xml {
        kind: "PopupManager".into(),
        id: Some("PlayerCardHost".into()),
        children: vec![dialog],
        ..Xml::default()
    }
}

impl PlayerCardPanels {
    pub(super) fn find(ui: &mut Ui, controls: &mut Controls<MenuAction>) -> Result<Self, Error> {
        let host = ui.named("PlayerCardHost")?;
        let dialog = ui.resolve(host, "PlayerCardDialog")?;
        let close = ui.resolve(host, "ClosePlayerCard")?;
        controls.bind(ui, close, MenuAction::ClosePlayerCard, 0)?;
        let mut rows = Vec::with_capacity(MAX_PLAYER_CARD_RATINGS);
        for idx in 0..MAX_PLAYER_CARD_RATINGS {
            let row = ui.resolve(host, &format!("PlayerCardRating{idx}"))?;
            rows.push(RatingRowPanels {
                row,
                mode: ui.resolve(row, "Mode")?,
                rank: ui.resolve(row, "Rank")?,
                rating: ui.resolve(row, "Rating")?,
                confidence: ui.resolve(row, "Confidence")?,
                games: ui.resolve(row, "Games")?,
                record: ui.resolve(row, "Record")?,
            });
        }
        Ok(Self {
            host,
            dialog,
            avatar: avatar_image(ui, host, "PlayerCardAvatar")?,
            name: ui.resolve(host, "PlayerCardName")?,
            status: ui.resolve(host, "PlayerCardStatus")?,
            table: ui.resolve(host, "PlayerCardRatingsTable")?,
            rows,
            unranked: ui.resolve(host, "PlayerCardUnranked")?,
        })
    }

    pub(super) fn bind(&self, ui: &mut Ui, card: Option<&PlayerCardView<'_>>) -> Result<(), Error> {
        super::lobby::show_popup(ui, self.host, self.dialog, card.is_some())?;
        let Some(card) = card else {
            return Ok(());
        };
        ui.native_text(self.name, Some(UiText::Player(card.nickname.clone())))?;
        ui.bind_image(self.avatar, card.avatar.clone())?;

        let status_tok = if let Some(err) = card.error {
            Some(ui.token(err)?)
        } else if card.is_loading {
            Some(ui.token("DotaOSS_PlayerCard_Loading")?)
        } else {
            None
        };
        ui.toggle(self.status, "Negative", card.error.is_some())?;
        ui.set_visible(self.status, status_tok.is_some())?;
        ui.native_text(self.status, status_tok.map(UiText::Token))?;

        let has_ratings = !card.ratings.is_empty();
        ui.set_visible(self.table, has_ratings)?;
        ui.set_visible(
            self.unranked,
            !has_ratings && !card.is_loading && card.error.is_none(),
        )?;
        for (idx, slot) in self.rows.iter().enumerate() {
            let Some(entry) = card.ratings.get(idx) else {
                ui.set_visible(slot.row, false)?;
                continue;
            };
            ui.set_visible(slot.row, true)?;
            bind_rating_row(ui, slot, entry)?;
        }
        Ok(())
    }
}

fn bind_rating_row(
    ui: &mut Ui,
    slot: &RatingRowPanels,
    entry: &PlayerRatingRow,
) -> Result<(), Error> {
    let mode_tok = ui.token(entry.mode_token)?;
    ui.native_text(slot.mode, Some(UiText::Token(mode_tok)))?;
    let rank_text = if entry.rank > 0 {
        format!("#{}", entry.rank)
    } else {
        "\u{2014}".to_owned()
    };
    if let Ok(pt) = PlayerText::new(&rank_text) {
        ui.native_text(slot.rank, Some(UiText::Player(pt)))?;
    }
    if let Ok(pt) = PlayerText::new(&entry.rating.to_string()) {
        ui.native_text(slot.rating, Some(UiText::Player(pt)))?;
    }
    if let Ok(pt) = PlayerText::new(&format!("±{}", entry.confidence)) {
        ui.native_text(slot.confidence, Some(UiText::Player(pt)))?;
    }
    if let Ok(pt) = PlayerText::new(&entry.games.to_string()) {
        ui.native_text(slot.games, Some(UiText::Player(pt)))?;
    }
    if let Ok(pt) = PlayerText::new(&format!("{}-{}", entry.wins, entry.losses)) {
        ui.native_text(slot.record, Some(UiText::Player(pt)))?;
    }
    Ok(())
}
