//! Live coordinator leaderboard queries, debounced prefix filtering, and stale-reply handling.
use super::{DashboardView, MenuStage, at_duration, fault_notice_token};
use gemdota_coordinator::{
    Answer, Command, Fault, Group as CoordinatorGroup, LadderPage, LadderRow as CoordinatorRow,
    Mode as CoordinatorMode, PlayerId, RequestId,
};
use gemdota_engine::api::{Duration as EngineDuration, Instant};
use gemdota_ui::{
    PlayerText,
    menu::{LadderFilter, LadderRow, MAX_LADDER_ROWS},
};

/// Monotonic debounce pause after typing in the ladder prefix box before querying the service.
const SEARCH_DEBOUNCE_NANOS: u64 = 150_000_000;

#[derive(Default)]
pub(super) struct LadderState {
    pub mode_all_pick: bool,
    pub filter: LadderFilter,
    pub search: String,
    pub rows: Vec<LadderRow>,
    /// Coordinator account IDs parallel to [`Self::rows`] for profile inspection and avatars.
    pub players: Vec<PlayerId>,
    pub own: Option<LadderRow>,
    pub own_player: Option<PlayerId>,
    /// `true` when rows came from a live coordinator rather than a direct test fixture.
    pub from_service: bool,
    /// Active in-flight `Command::Ladder` request ID; older replies are dropped.
    pub pending_request: Option<RequestId>,
    /// Monotonic deadline when a debounced prefix search should fire.
    pub search_due: Option<Instant>,
    /// Set when entering `DashboardView::Ladder` so the next coordinator step queries immediately.
    pub needs_refresh: bool,
    /// `true` while the dashboard status notice displays a ladder query fault.
    pub showing_notice: bool,
}

impl LadderState {
    pub fn set_fixture(&mut self, rows: Vec<LadderRow>) {
        self.rows = rows;
        self.players.clear();
        self.own = None;
        self.own_player = None;
        self.from_service = false;
        self.pending_request = None;
        self.search_due = None;
        self.needs_refresh = false;
        self.showing_notice = false;
    }

    pub fn on_service_change(&mut self, on_ladder_page: bool) {
        self.pending_request = None;
        self.search_due = None;
        self.needs_refresh = on_ladder_page;
        if self.from_service {
            self.rows.clear();
            self.players.clear();
            self.own = None;
            self.own_player = None;
            self.from_service = false;
        }
    }

    pub fn apply_page(&mut self, page: &LadderPage) {
        self.rows.clear();
        self.players.clear();
        for row in page.rows.iter().take(MAX_LADDER_ROWS) {
            self.rows.push(map_ladder_row(row));
            self.players.push(row.player);
        }
        self.own = page.own.as_ref().map(map_ladder_row);
        self.own_player = page.own.as_ref().map(|row| row.player);
        self.from_service = true;
    }

    #[must_use]
    pub fn displayed_rows(&self) -> Vec<LadderRow> {
        if self.from_service {
            return self.rows.iter().take(MAX_LADDER_ROWS).cloned().collect();
        }
        let looked_for = self.search.trim().to_lowercase();
        self.rows
            .iter()
            .filter(|row| {
                looked_for.is_empty() || row.player.as_str().to_lowercase().contains(&looked_for)
            })
            .take(MAX_LADDER_ROWS)
            .cloned()
            .collect()
    }

    #[must_use]
    pub fn query_command(&self) -> Command {
        Command::Ladder {
            mode: if self.mode_all_pick {
                CoordinatorMode::AllPick
            } else {
                CoordinatorMode::SoloMid
            },
            group: match self.filter {
                LadderFilter::Humans => CoordinatorGroup::Humans,
                LadderFilter::Bots => CoordinatorGroup::Bots,
            },
            prefix: self.search.trim().to_owned(),
        }
    }
}

fn map_ladder_row(row: &CoordinatorRow) -> LadderRow {
    let player = PlayerText::new(&row.nickname).unwrap_or_default();
    LadderRow {
        rank: row.rank,
        player,
        rating: row.rating,
        confidence: row.deviation,
        games: row.games,
        wins: row.wins,
        losses: row.losses,
    }
}

impl MenuStage {
    /// Whether the active primary target is authenticated on a coordinator that offers a ladder.
    #[must_use]
    pub(super) fn can_query_ladder(&self) -> bool {
        self.logged_in_me.is_some()
            && self
                .active_target
                .as_ref()
                .is_some_and(|target| target.kind.features.ladder)
    }

    /// Immediately issues `Command::Ladder` for the active mode, group, and prefix when online.
    pub(super) fn request_ladder(&mut self, at: Instant) {
        self.ladder.needs_refresh = false;
        self.ladder.search_due = None;
        if !self.can_query_ladder() {
            return;
        }
        let command = self.ladder.query_command();
        let request = self.desk.ask(at_duration(at), command);
        self.ladder.pending_request = Some(request);
    }

    /// Fires a pending ladder entry refresh or expired prefix search debounce at `at`.
    pub(super) fn flush_ladder_query(&mut self, at: Instant) {
        if self.view != DashboardView::Ladder || !self.can_query_ladder() {
            return;
        }
        if self.ladder.needs_refresh || self.ladder.search_due.is_some_and(|due| at >= due) {
            self.request_ladder(at);
        }
    }

    /// Schedules a debounced ladder prefix query after typing into `LadderSearch`.
    pub(super) fn schedule_ladder_search(&mut self, at: Instant) {
        if self.can_query_ladder() {
            self.ladder.search_due = at
                .after(EngineDuration::from_nanos(SEARCH_DEBOUNCE_NANOS))
                .ok();
        }
    }

    /// Handles `Event::Answered` for ladder requests, dropping any stale out-of-order reply.
    pub(super) fn on_ladder_answered(
        &mut self,
        request: RequestId,
        result: &Result<Answer, Fault>,
    ) -> bool {
        if self.ladder.pending_request != Some(request) {
            return matches!(result, Ok(Answer::Ladder(_)));
        }
        self.ladder.pending_request = None;
        match result {
            Ok(Answer::Ladder(page)) => {
                self.ladder.apply_page(page);
                if self.ladder.showing_notice {
                    self.clear_notice();
                }
                self.bump_dashboard_revision();
            }
            Err(fault) => {
                self.set_notice_of(fault_notice_token(fault.kind));
                self.ladder.showing_notice = true;
            }
            _ => {}
        }
        true
    }
}
