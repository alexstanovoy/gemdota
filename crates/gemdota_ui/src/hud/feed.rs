use crate::{
    Document, Error, Image, LayoutUnit, LocKey, PanelId, PanelPlacement, Stock, Ui, UiText, UiTime,
    sound::Reuse,
    stock::{element, root, widget},
};
use heatel::panorama::StyleInclude;
use line::Piece;

mod line;

/// A kill first listed later than this is history, as after a jump in a replay.
const NEWS_MICROS: u64 = 1_000_000;
/// Word-space gap between adjacent inline text runs in `18px bold` `EventListLabel`
/// (matches `.CombatEventGold`'s `5px` leading space in `hud.css`).
const WORD_GAP_PX: i32 = 5;
/// Full row height of `DOTACombatEventRow` / `EventListLabel` so `.CombatEventKillIcon`
/// (with `margin-top: -4px` cancelling `padding-top: 4px`) spans edge-to-edge vertically.
const KILL_ICON_HEIGHT_PX: i32 = 30;
/// Horizontal spacing on each side of `.CombatEventKillIcon` (stock `2px` margin plus inline word
/// space around `{s:killed_icon}`).
const KILL_ICON_GAP_PX: i32 = 6;

/// The stock classes that give the name of a player the colour of its seat.
const SEAT_CLASSES: [&str; 10] = [
    "PlayerSlot0",
    "PlayerSlot1",
    "PlayerSlot2",
    "PlayerSlot3",
    "PlayerSlot4",
    "PlayerSlot5",
    "PlayerSlot6",
    "PlayerSlot7",
    "PlayerSlot8",
    "PlayerSlot9",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Ally,
    Enemy,
    Neutral,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Participant {
    /// The place of the player among the ten of a match, whose colour its name takes.
    pub seat: Option<usize>,
    pub team_prefix: Option<LocKey>,
    pub name: UiText,
    pub icon: Option<Image>,
}

/// Permitted facts of a kill. The engine stamps presentation time, supplies
/// credit and chooses the side. A hidden killer is represented by None.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kill {
    pub at: UiTime,
    /// A player's hero fell. The stock feed rings for nothing else.
    pub hero: bool,
    pub killer: Option<Participant>,
    pub victim: Participant,
    pub bounty: Option<u32>,
    pub streak: Option<LocKey>,
    pub side: Side,
}

/// What stands in a place of a line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LineValue {
    Player(Participant),
    /// Another line, which may have places of its own.
    Line(LocKey),
    Number(i32),
    /// An amount with its coin, and what is said after it.
    Gold(u32, Option<LocKey>),
    Picture(Image),
}

/// How the stock sheet sets some news apart from the rest.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NewsLook {
    #[default]
    Plain,
    Buyback,
}

/// What the game tells of in the feed besides kills, in its own words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct News {
    pub at: UiTime,
    pub side: Side,
    pub look: NewsLook,
    pub line: LocKey,
    /// What stands in the places of the line, by their names. Places for pictures of the sheet need
    /// nothing.
    pub values: Vec<(&'static str, LineValue)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Told<'a> {
    Kill(&'a Kill),
    News(&'a News),
}

impl Told<'_> {
    fn at(self) -> UiTime {
        match self {
            Self::Kill(kill) => kill.at,
            Self::News(news) => news.at,
        }
    }

    fn kept(self) -> Entry {
        match self {
            Self::Kill(kill) => Entry::Kill(Box::new(kill.clone())),
            Self::News(news) => Entry::News(news.clone()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Entry {
    Kill(Box<Kill>),
    News(News),
}

impl Entry {
    fn told(&self) -> Told<'_> {
        match self {
            Self::Kill(kill) => Told::Kill(kill),
            Self::News(news) => Told::News(news),
        }
    }
}

/// The pieces of a row that have the words of a line and the pictures of the sheet between them.
const WORDS: [&str; 4] = ["Words0", "Words1", "Words2", "Words3"];
const PICTURES: [&str; 2] = ["Picture0", "Picture1"];
/// The team, the name and the picture of each of the two that a row can name.
const NAMED: [[&str; 3]; 2] = [
    ["KillerTeam", "Killer", "KillerIcon"],
    ["VictimTeam", "Victim", "VictimIcon"],
];
/// How deep lines may stand within each other: a rune within the line of whoever took it.
const LINE_DEPTH: usize = 2;

pub(super) fn compose(stock: &mut Stock<'_>, doc: &mut Document) -> Result<(), Error> {
    let mut events = stock.layout("DOTACombatEvents")?;
    let manager = element(root(&mut events)?, "ToastManager")?;
    let count = manager
        .attr("maxtoastsvisible")
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or(Error::InvalidBinding("invalid ToastManager capacity"))?;
    for i in 0..count {
        let mut toast = widget("DOTACombatEventRow", format!("Kill{i}"));
        toast.classes.push("ToastPanel".into());
        manager.children.push(toast);
    }
    doc.register(events)?;
    let mut row = stock.layout("DOTACombatEventRow")?;
    row.styles.push(StyleInclude {
        path: super::HUD_CSS_INCLUDE.into(),
    });
    let label = element(root(&mut row)?, "EventLabel")?;
    // Native inline runs inherit the event label's typography. Icons are
    // panels styled by the same VCSS declarations as the real combat row.
    for (kind, name, class) in [
        ("Image", "KillerIcon", "CombatEventHeroIcon"),
        ("TextRun", "KillerTeam", ""),
        ("TextRun", "Killer", "PlayerColor"),
        ("TextRun", "KillerStreak", ""),
        ("Image", "KillIcon", "CombatEventKillIcon"),
        ("Image", "VictimIcon", "CombatEventHeroIcon"),
        ("TextRun", "VictimTeam", ""),
        ("TextRun", "Victim", "PlayerColor"),
        ("TextRun", "Bounty", "CombatEventGold"),
        ("Image", "GoldIcon", "CombatEventGoldIcon"),
        ("Image", "RuneIcon", ""),
    ]
    .into_iter()
    .chain(WORDS.map(|name| ("TextRun", name, "")))
    .chain(PICTURES.map(|name| ("Image", name, "")))
    {
        let mut child = widget(kind, name.into());
        if !class.is_empty() {
            child.classes.push(class.into());
        }
        label.children.push(child);
    }
    doc.register(row)
}

struct Row {
    panel: PanelId,
    label: PanelId,
    /// The pieces of the row in the order of a kill.
    pieces: Vec<PanelId>,
    event: Option<Entry>,
}

pub(super) struct Feed {
    rows: Vec<Row>,
    duration: u64,
}

impl Feed {
    pub fn new(ui: &mut Ui) -> Result<Self, Error> {
        let manager = ui.resolve(ui.named("combat_events")?, "ToastManager")?;
        let duration =
            ui.panel(manager)?
                .attr("toastduration")
                .and_then(crate::motion::micros)
                .filter(|&n| n > 0)
                .ok_or(Error::InvalidBinding("invalid ToastManager duration"))? as u64;
        let panels = ui.descendants(manager)?.iter();
        let panels = panels.filter(|panel| panel.kind == "DOTACombatEventRow");
        let panels: Vec<_> = panels.map(|panel| panel.id).collect();
        let mut rows = Vec::with_capacity(panels.len());
        for panel in panels {
            ui.set_visible(panel, false)?;
            let label = ui.resolve(panel, "EventLabel")?;
            let pieces = ui.nodes[label.index()].children.iter();
            rows.push(Row {
                panel,
                label,
                pieces: pieces.map(|&piece| ui.rows[piece].id).collect(),
                event: None,
            });
        }
        Ok(Self { rows, duration })
    }

    pub fn deadline(&self) -> Option<UiTime> {
        let oldest = self.rows.first()?.event.as_ref()?;
        Some(UiTime::from_micros(
            oldest.told().at().as_micros().saturating_add(self.duration),
        ))
    }

    /// Both are told oldest first.
    pub fn bind(
        &mut self,
        ui: &mut Ui,
        at: UiTime,
        kills: &[Kill],
        news: &[News],
    ) -> Result<(), Error> {
        let is_shown = |event: &Told<'_>| at.as_micros() - event.at().as_micros() < self.duration;
        let kills = kills.iter().map(Told::Kill);
        let events = kills.chain(news.iter().map(Told::News));
        let mut events: Vec<_> = events.filter(is_shown).collect();
        events.sort_by_key(|event| event.at());
        let start = events.len().saturating_sub(self.rows.len());
        for n in 0..self.rows.len() {
            let event = events.get(start + n).copied();
            if self.rows[n].event.as_ref().map(Entry::told) == event {
                if event.is_none() {
                    break;
                }
                continue;
            }
            let panel = self.rows[n].panel;
            ui.set_visible(panel, event.is_some())?;
            if let Some(event) = event {
                self.rows[n].fill(ui, event)?;
                // Older ones leave from the top, so the rest move up.
                let told = |row: &Row| row.event.as_ref().map(Entry::told) == Some(event);
                let listed = self.rows[n..].iter().any(told);
                let age = at.as_micros() - event.at().as_micros();
                let news = !listed && age <= NEWS_MICROS;
                ui.reuse(panel, if news { Reuse::New } else { Reuse::Moved })?;
            }
            self.rows[n].event = event.map(Told::kept);
        }
        Ok(())
    }
}

impl Row {
    fn fill(&self, ui: &mut Ui, event: Told<'_>) -> Result<(), Error> {
        let (side, look) = match event {
            Told::Kill(kill) => (kill.side, NewsLook::Plain),
            Told::News(news) => (news.side, news.look),
        };
        let is_kill = matches!(event, Told::Kill(kill) if kill.hero);
        let host = self.panel;
        ui.trigger_class(host, "ToastVisible")?;
        ui.toggle(host, "event_dota_player_kill", is_kill)?;
        ui.toggle(host, "event_bought_back", look == NewsLook::Buyback)?;
        ui.toggle(host, "AllyEvent", side == Side::Ally)?;
        ui.toggle(host, "EnemyEvent", side == Side::Enemy)?;
        for &piece in &self.pieces {
            ui.set_visible(piece, false)?;
            ui.native_text(piece, None)?;
        }
        match event {
            Told::Kill(kill) => {
                ui.reorder_children(self.label, &self.pieces)?;
                self.fill_kill(ui, kill)
            }
            Told::News(news) => {
                let mut line = Line::default();
                line.write(ui, host, &news.line, &news.values, LINE_DEPTH)?;
                let unused = self
                    .pieces
                    .iter()
                    .filter(|piece| !line.used.contains(piece));
                let order: Vec<_> = line.used.iter().chain(unused).copied().collect();
                ui.reorder_children(self.label, &order)
            }
        }
    }

    fn fill_kill(&self, ui: &mut Ui, kill: &Kill) -> Result<(), Error> {
        let host = self.panel;
        for (names, who) in NAMED.iter().zip([kill.killer.as_ref(), Some(&kill.victim)]) {
            if let Some(who) = who {
                name(ui, host, names, who, false)?;
            }
        }
        let streak = ui.resolve(host, "KillerStreak")?;
        let streak_text = kill.streak.clone().map(UiText::Token);
        let has_streak = streak_text.is_some();
        ui.set_visible(streak, has_streak)?;
        ui.native_text(streak, streak_text)?;
        ui.set_panel_placement(streak, after(has_streak && kill.killer.is_some()))?;
        let kill_icon = ui.resolve(host, "KillIcon")?;
        ui.set_visible(kill_icon, true)?;
        ui.set_panel_placement(
            kill_icon,
            PanelPlacement {
                height: Some(LayoutUnit::px(KILL_ICON_HEIGHT_PX)),
                margin_left: kill
                    .killer
                    .is_some()
                    .then_some(LayoutUnit::px(KILL_ICON_GAP_PX)),
                margin_right: Some(LayoutUnit::px(KILL_ICON_GAP_PX)),
                ..PanelPlacement::default()
            },
        )?;
        kill.bounty.map_or(Ok(()), |bounty| {
            pay(ui, host, bounty)?;
            Ok(())
        })
    }
}

/// Where a piece stands that a space may part from the one before.
fn after(is_apart: bool) -> PanelPlacement {
    PanelPlacement {
        margin_left: is_apart.then_some(LayoutUnit::px(WORD_GAP_PX)),
        ..PanelPlacement::default()
    }
}

/// Shows who takes part in the pieces of these names, and tells which they are in their order.
fn name(
    ui: &mut Ui,
    host: PanelId,
    [team, name, icon]: &[&str; 3],
    who: &Participant,
    is_apart: bool,
) -> Result<[PanelId; 3], Error> {
    let picture = ui.resolve(host, icon)?;
    ui.set_visible(picture, who.icon.is_some())?;
    ui.bind_image(picture, who.icon.clone())?;
    ui.set_panel_placement(picture, after(is_apart))?;
    let is_apart = is_apart && who.icon.is_none();
    let team = ui.resolve(host, team)?;
    let has_team = who.team_prefix.is_some();
    ui.set_visible(team, has_team)?;
    ui.native_text(team, who.team_prefix.clone().map(UiText::Token))?;
    ui.set_panel_placement(team, after(is_apart))?;
    let text = ui.resolve(host, name)?;
    ui.set_visible(text, true)?;
    ui.native_text(text, Some(who.name.clone()))?;
    ui.set_panel_placement(text, after(is_apart || has_team))?;
    for (n, class) in SEAT_CLASSES.iter().enumerate() {
        ui.toggle(text, class, who.seat == Some(n))?;
    }
    Ok([picture, team, text])
}

/// Shows gold with its coin.
fn pay(ui: &mut Ui, host: PanelId, gold: u32) -> Result<[PanelId; 2], Error> {
    let bounty = ui.resolve(host, "Bounty")?;
    ui.set_visible(bounty, true)?;
    ui.native_text(bounty, Some(UiText::Unsigned(gold)))?;
    let coin = ui.resolve(host, "GoldIcon")?;
    ui.set_visible(coin, true)?;
    Ok([bounty, coin])
}

/// A line of the game as it is written into the pieces of a row.
#[derive(Default)]
struct Line {
    /// The pieces that have something of it, in its order.
    used: Vec<PanelId>,
    words: usize,
    pictures: usize,
    named: usize,
}

impl Line {
    fn write(
        &mut self,
        ui: &mut Ui,
        host: PanelId,
        line: &LocKey,
        values: &[(&'static str, LineValue)],
        depth: usize,
    ) -> Result<(), Error> {
        let locale = ui.locale.clone();
        let text = locale.get(line).unwrap_or_default();
        for part in line::parts(text) {
            let is_apart = part.is_apart;
            match part.piece {
                Piece::Words(words) => self.say(ui, host, &words, is_apart)?,
                Piece::Place(place) => {
                    if let Some(class) = line::picture_class(place) {
                        self.picture(ui, host, class, is_apart)?;
                        continue;
                    }
                    let value = values.iter().find(|(name, _)| *name == place);
                    match value.map(|(_, value)| value) {
                        Some(LineValue::Player(who)) => self.name(ui, host, who, is_apart)?,
                        Some(LineValue::Number(number)) => {
                            self.say(ui, host, &number.to_string(), is_apart)?;
                        }
                        Some(LineValue::Gold(gold, whose)) => {
                            self.used.extend(pay(ui, host, *gold)?);
                            if let Some(whose) = whose.as_ref().and_then(|whose| locale.get(whose))
                            {
                                self.say(ui, host, whose, true)?;
                            }
                        }
                        Some(LineValue::Picture(image)) => {
                            let picture = ui.resolve(host, "RuneIcon")?;
                            ui.bind_image(picture, Some(image.clone()))?;
                            ui.set_panel_placement(picture, after(is_apart))?;
                            self.show(ui, picture)?;
                        }
                        Some(LineValue::Line(line)) if depth > 1 => {
                            self.write(ui, host, line, values, depth - 1)?;
                        }
                        _ => (),
                    }
                }
            }
        }
        Ok(())
    }

    fn show(&mut self, ui: &mut Ui, piece: PanelId) -> Result<(), Error> {
        self.used.push(piece);
        ui.set_visible(piece, true)
    }

    fn say(
        &mut self,
        ui: &mut Ui,
        host: PanelId,
        words: &str,
        is_apart: bool,
    ) -> Result<(), Error> {
        let piece = WORDS.get(self.words).ok_or(Error::Limit("feed words"))?;
        self.words += 1;
        let piece = ui.resolve(host, piece)?;
        ui.set_rich_html(piece, Some(words))?;
        ui.set_panel_placement(piece, after(is_apart))?;
        self.show(ui, piece)
    }

    fn picture(
        &mut self,
        ui: &mut Ui,
        host: PanelId,
        class: &str,
        is_apart: bool,
    ) -> Result<(), Error> {
        let piece = PICTURES.get(self.pictures);
        let piece = piece.ok_or(Error::Limit("feed pictures"))?;
        self.pictures += 1;
        let piece = ui.resolve(host, piece)?;
        for own in line::picture_classes() {
            ui.toggle(piece, own, own == class)?;
        }
        ui.set_panel_placement(piece, after(is_apart))?;
        self.show(ui, piece)
    }

    fn name(
        &mut self,
        ui: &mut Ui,
        host: PanelId,
        who: &Participant,
        is_apart: bool,
    ) -> Result<(), Error> {
        let names = NAMED.get(self.named).ok_or(Error::Limit("feed names"))?;
        self.named += 1;
        self.used.extend(name(ui, host, names, who, is_apart)?);
        Ok(())
    }
}
