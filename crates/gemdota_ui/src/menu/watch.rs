//! The replays on this computer, in the page of the game that lists downloaded ones.
use super::{
    Controls,
    dashboard::{MenuAction, remove_by_class, text_panel},
    lobby::include,
    remove,
};
use crate::{
    Document, Error, LocKey, PanelId, PlayerText, Stock, Ui, UiText,
    stock::{element, root, widget},
};
use heatel::panorama::Panel as Xml;

/// How many replays the page has room for.
pub const MAX_RECORDINGS: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordingRow {
    pub label: PlayerText,
    /// How many played, or none if it is not known.
    pub players: u16,
    pub capacity: u16,
    /// Whether this build can play it.
    pub compatible: bool,
    /// Why it cannot, if there is more to tell than that another build made it.
    pub note: Option<PlayerText>,
}

pub(super) fn register(stock: &mut Stock<'_>, doc: &mut Document) -> Result<(), Error> {
    let mut page = stock.layout("DOTAWatchDownloadsPage")?;
    page.styles.push(include("gemdota/pages.vcss"));
    let tree = root(&mut page)?;
    remove(tree, &["DiskSpace"]);
    let action = |id: &str, class: &[&str], token: &str| {
        let classes = [&["ButtonBevel", "FormAction"], class].concat();
        text_panel("TextButton", Some(id), &classes, Some(token))
    };
    element(tree, "Header")?.children.push(Xml {
        kind: "Panel".into(),
        classes: vec!["Row".into(), "ReplayActions".into()],
        children: vec![
            action("OpenReplay", &[], "#DotaOSS_Watch_Open"),
            action("RefreshReplays", &["Inset"], "#DotaOSS_Watch_Refresh"),
        ],
        ..Xml::default()
    });
    let list = element(tree, "ElementsContainer")?;
    let notice = text_panel(
        "Label",
        Some("WatchNotice"),
        &["Hint", "Spaced", "Inset"],
        None,
    );
    list.children.push(notice);
    let rows =
        (0..MAX_RECORDINGS).map(|n| widget("DOTAWatchDownloadsElement", format!("Replay{n}")));
    list.children.extend(rows);
    doc.register(page)?;

    let mut row = stock.layout("DOTAWatchDownloadsElement")?;
    row.styles.push(include("gemdota/pages.vcss"));
    let tree = root(&mut row)?;
    tree.classes.push("NoMatchData".into());
    // A file has a name and players here. The game also knows its match, and how large it is.
    remove(
        tree,
        &[
            "NameEditIcon",
            "NameEdit",
            "Duration",
            "MatchDetailsBlock",
            "TournamentBlock",
            "Size",
            "Delete",
        ],
    );
    remove_by_class(tree, &["Date"]);
    for (id, text) in [
        ("MatchID", Some("#DotaOSS_Watch_Players")),
        ("NoMatchDetailsText", None),
    ] {
        let label = element(tree, id)?;
        *label = text_panel("Label", Some(id), &[], text);
    }
    let note = element(tree, "NoMatchDetailsBlock")?;
    note.classes.push("VerticalCenter".into());
    doc.register(row)
}

pub(super) struct WatchPanels {
    count: PanelId,
    notice: PanelId,
    rows: Vec<PanelId>,
}

impl WatchPanels {
    pub(super) fn find(
        ui: &mut Ui,
        controls: &mut Controls<MenuAction>,
        page: PanelId,
    ) -> Result<Self, Error> {
        for (name, action) in [
            ("OpenReplay", MenuAction::OpenReplay),
            ("RefreshReplays", MenuAction::RefreshRecordings),
        ] {
            let button = ui.resolve(page, name)?;
            controls.bind(ui, button, action, 0)?;
        }
        let rows = (0..MAX_RECORDINGS).map(|n| ui.resolve(page, &format!("Replay{n}")));
        Ok(Self {
            count: ui.resolve(page, "ReplayCount")?,
            notice: ui.resolve(page, "WatchNotice")?,
            rows: rows.collect::<Result<_, _>>()?,
        })
    }

    pub(super) fn bind(
        &self,
        ui: &mut Ui,
        controls: &mut Controls<MenuAction>,
        recordings: &[RecordingRow],
        on_disk: usize,
        notice: Option<&PlayerText>,
        revision: u64,
    ) -> Result<(), Error> {
        let on_disk = i32::try_from(on_disk).unwrap_or(i32::MAX);
        ui.number(self.count, "replay_count", on_disk)?;
        let empty = (recordings.is_empty() && notice.is_none())
            .then(|| ui.token("DotaOSS_Watch_Empty"))
            .transpose()?
            .map(UiText::Token);
        let notice = notice.cloned().map(UiText::Player).or(empty);
        ui.set_visible(self.notice, notice.is_some())?;
        ui.native_text(self.notice, notice)?;
        let other_build = ui.token("DotaOSS_Watch_OtherBuild")?;
        for (n, &row) in self.rows.iter().enumerate() {
            let recording = recordings.get(n);
            ui.set_visible(row, recording.is_some())?;
            if let Some(recording) = recording {
                bind_row(ui, row, recording, &other_build)?;
                let watch = ui.resolve(row, "Watch")?;
                controls.bind(ui, watch, MenuAction::WatchRecording(n as u16), revision)?;
            }
        }
        Ok(())
    }
}

fn bind_row(
    ui: &mut Ui,
    row: PanelId,
    recording: &RecordingRow,
    other_build: &LocKey,
) -> Result<(), Error> {
    ui.string(row, "name", UiText::Player(recording.label.clone()))?;
    ui.number(row, "players", recording.players.into())?;
    ui.number(row, "seats", recording.capacity.into())?;
    let players = ui.resolve(row, "MatchID")?;
    ui.set_visible(players, recording.players > 0)?;
    let why_not = (!recording.compatible).then(|| match &recording.note {
        Some(note) => UiText::Player(note.clone()),
        None => UiText::Token(other_build.clone()),
    });
    let details = ui.resolve(row, "NoMatchDetailsText")?;
    ui.native_text(details, why_not)?;
    let watch = ui.resolve(row, "Watch")?;
    ui.set_enabled(watch, recording.compatible)
}
