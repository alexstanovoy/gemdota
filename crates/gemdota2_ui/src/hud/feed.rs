use crate::{
    Document, Error, Image, LayoutUnit, LocKey, PanelId, PanelPlacement, Stock, Ui, UiText, UiTime,
    sound::Reuse,
    stock::{element, root, widget},
};
use heatel::panorama::StyleInclude;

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
    ] {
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
    event: Option<Kill>,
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
        let rows: Vec<_> = ui
            .descendants(manager)?
            .iter()
            .filter(|p| p.kind == "DOTACombatEventRow")
            .map(|p| Row {
                panel: p.id,
                event: None,
            })
            .collect();
        for row in &rows {
            ui.set_visible(row.panel, false)?;
        }
        Ok(Self { rows, duration })
    }

    pub fn deadline(&self) -> Option<UiTime> {
        let oldest = self.rows.first()?.event.as_ref()?;
        Some(UiTime::from_micros(
            oldest.at.as_micros().saturating_add(self.duration),
        ))
    }

    pub fn bind(&mut self, ui: &mut Ui, at: UiTime, kills: &[Kill]) -> Result<(), Error> {
        let events = kills
            .iter()
            .rev()
            .take(self.rows.len())
            .take_while(|e| at.as_micros() - e.at.as_micros() < self.duration)
            .count();
        let start = kills.len() - events;
        for n in 0..self.rows.len() {
            let kill = kills.get(start + n);
            if self.rows[n].event.as_ref() == kill {
                if kill.is_none() {
                    break;
                }
                continue;
            }
            let panel = self.rows[n].panel;
            ui.set_visible(panel, kill.is_some())?;
            if let Some(k) = kill {
                Self::fill(ui, panel, k)?;
                // Older kills leave from the top, so the rest move up.
                let listed = self.rows[n..].iter().any(|row| row.event.as_ref() == kill);
                let age = at.as_micros() - k.at.as_micros();
                let news = !listed && age <= NEWS_MICROS;
                ui.reuse(panel, if news { Reuse::New } else { Reuse::Moved })?;
            }
            self.rows[n].event = kill.cloned();
        }
        Ok(())
    }

    fn fill(ui: &mut Ui, host: PanelId, kill: &Kill) -> Result<(), Error> {
        ui.trigger_class(host, "ToastVisible")?;
        ui.toggle(host, "event_dota_player_kill", kill.hero)?;
        ui.toggle(host, "AllyEvent", kill.side == Side::Ally)?;
        ui.toggle(host, "EnemyEvent", kill.side == Side::Enemy)?;
        for (team_id, name, icon, who) in [
            ("KillerTeam", "Killer", "KillerIcon", kill.killer.as_ref()),
            ("VictimTeam", "Victim", "VictimIcon", Some(&kill.victim)),
        ] {
            let team_run = ui.resolve(host, team_id)?;
            let prefix = who.and_then(|p| p.team_prefix.clone()).map(UiText::Token);
            let has_prefix = prefix.is_some();
            ui.set_visible(team_run, has_prefix)?;
            ui.native_text(team_run, prefix)?;
            let text = ui.resolve(host, name)?;
            ui.set_visible(text, who.is_some())?;
            ui.native_text(text, who.map(|p| p.name.clone()))?;
            ui.set_panel_placement(
                text,
                PanelPlacement {
                    margin_left: has_prefix.then_some(LayoutUnit::px(WORD_GAP_PX)),
                    ..PanelPlacement::default()
                },
            )?;
            let seat = who.and_then(|p| p.seat);
            for (n, class) in SEAT_CLASSES.iter().enumerate() {
                ui.toggle(text, class, seat == Some(n))?;
            }
            let picture = ui.resolve(host, icon)?;
            let source = who.and_then(|p| p.icon.clone());
            ui.set_visible(picture, source.is_some())?;
            ui.bind_image(picture, source)?;
        }
        let streak = ui.resolve(host, "KillerStreak")?;
        let streak_text = kill.streak.clone().map(UiText::Token);
        let has_streak = streak_text.is_some();
        ui.set_visible(streak, has_streak)?;
        ui.native_text(streak, streak_text)?;
        ui.set_panel_placement(
            streak,
            PanelPlacement {
                margin_left: (has_streak && kill.killer.is_some())
                    .then_some(LayoutUnit::px(WORD_GAP_PX)),
                ..PanelPlacement::default()
            },
        )?;
        let kill_icon = ui.resolve(host, "KillIcon")?;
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
        let bounty = ui.resolve(host, "Bounty")?;
        ui.set_visible(bounty, kill.bounty.is_some())?;
        ui.native_text(bounty, kill.bounty.map(UiText::Unsigned))?;
        ui.set_visible(ui.resolve(host, "GoldIcon")?, kill.bounty.is_some())
    }
}
