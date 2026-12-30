//! Live coordinator leaderboard queries, public player profile cards, and own rating sync.
use super::{DashboardView, MenuStage, at_duration, fault_notice_token};
use gemdota_coordinator::{
    Answer, Command, Fault, FaultKind, Group as CoordinatorGroup, LadderPage,
    LadderRow as CoordinatorRow, Mode as CoordinatorMode, PlayerCard, PlayerId, RequestId,
};
use gemdota_engine::api::{Duration as EngineDuration, Instant};
use gemdota_ui::{
    Image as UiImage, PlayerText,
    menu::{
        LadderFilter, LadderRow, MAX_LADDER_ROWS, MAX_PLAYER_CARD_RATINGS, PlayerCardView,
        PlayerRatingRow,
    },
};
use std::collections::BTreeSet;

/// Monotonic debounce pause after typing in the ladder prefix box before querying the service.
const SEARCH_DEBOUNCE_NANOS: u64 = 150_000_000;

/// Public player profile currently inspected in the dashboard modal.
pub(super) struct InspectedPlayer {
    pub player: PlayerId,
    pub nickname: String,
    pub request: Option<RequestId>,
    pub card: Option<PlayerCard>,
    pub error: Option<&'static str>,
}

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
    /// Currently inspected public player profile card modal, if open.
    pub inspected: Option<InspectedPlayer>,
    /// Active in-flight own-profile sync `Command::Player(me.player)` request ID.
    pub own_profile_request: Option<RequestId>,
    /// Latest synced public profile card for the signed-in account.
    pub own_card: Option<PlayerCard>,
    /// Background request IDs spawned internally so they never overwrite `last_coordinator_answer`.
    pub internal_requests: BTreeSet<RequestId>,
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
        self.inspected = None;
    }

    pub fn on_service_change(&mut self, on_ladder_page: bool) {
        self.pending_request = None;
        self.search_due = None;
        self.needs_refresh = on_ladder_page;
        self.inspected = None;
        self.own_profile_request = None;
        self.own_card = None;
        self.internal_requests.clear();
        if self.from_service {
            self.rows.clear();
            self.players.clear();
            self.own = None;
            self.own_player = None;
            self.from_service = false;
        }
    }

    pub fn close_inspected(&mut self) {
        self.inspected = None;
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
    pub fn own_ratings(&self) -> [Option<i32>; 2] {
        let mut ratings = [None; 2];
        let Some(card) = &self.own_card else {
            return ratings;
        };
        for &(mode, ref row) in &card.ratings {
            let slot = match mode {
                CoordinatorMode::SoloMid => 0,
                CoordinatorMode::AllPick => 1,
            };
            ratings[slot] = Some(row.rating);
        }
        ratings
    }

    #[must_use]
    pub fn inspected_ratings(&self) -> Vec<PlayerRatingRow> {
        let Some(card) = self.inspected.as_ref().and_then(|p| p.card.as_ref()) else {
            return Vec::new();
        };
        card.ratings
            .iter()
            .take(MAX_PLAYER_CARD_RATINGS)
            .map(|(mode, row)| PlayerRatingRow {
                mode_token: mode_token(*mode),
                rank: row.rank,
                rating: row.rating,
                confidence: row.deviation,
                games: row.games,
                wins: row.wins,
                losses: row.losses,
            })
            .collect()
    }

    #[must_use]
    pub fn inspected_view<'a>(
        &self,
        ratings: &'a [PlayerRatingRow],
        avatar: Option<UiImage>,
    ) -> Option<PlayerCardView<'a>> {
        let inspected = self.inspected.as_ref()?;
        let nickname = PlayerText::new(&inspected.nickname).unwrap_or_default();
        Some(PlayerCardView {
            nickname,
            avatar,
            ratings,
            is_loading: inspected.request.is_some(),
            error: inspected.error,
        })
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

const fn mode_token(mode: CoordinatorMode) -> &'static str {
    match mode {
        CoordinatorMode::SoloMid => "DotaOSS_Mode_SoloMid",
        CoordinatorMode::AllPick => "DotaOSS_Mode_AllPick",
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
        self.ladder.internal_requests.insert(request);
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

    /// Opens the public player profile card modal for visible Ladder row `index`.
    pub(super) fn inspect_ladder_row(&mut self, at: Instant, index: usize) {
        if !self.can_query_ladder() {
            return;
        }
        let Some(&player) = self.ladder.players.get(index) else {
            return;
        };
        let nickname = self
            .ladder
            .rows
            .get(index)
            .map_or_else(String::new, |row| row.player.as_str().to_owned());
        self.inspect_player(at, player, nickname);
    }

    /// Opens the public player profile card modal for the pinned "Your rank" row.
    pub(super) fn inspect_own_ladder_row(&mut self, at: Instant) {
        if !self.can_query_ladder() {
            return;
        }
        let Some(player) = self.ladder.own_player else {
            return;
        };
        let nickname = self
            .ladder
            .own
            .as_ref()
            .map_or_else(String::new, |row| row.player.as_str().to_owned());
        self.inspect_player(at, player, nickname);
    }

    fn inspect_player(&mut self, at: Instant, player: PlayerId, nickname: String) {
        let request = self.desk.ask(at_duration(at), Command::Player(player));
        self.ladder.internal_requests.insert(request);
        self.ladder.inspected = Some(InspectedPlayer {
            player,
            nickname,
            request: Some(request),
            card: None,
            error: None,
        });
        self.bump_dashboard_revision();
    }

    /// Requests the signed-in player's own public profile to sync ratings and avatar version.
    pub(super) fn request_own_profile(&mut self, at: Instant, player: PlayerId) {
        let supports_accounts = self
            .active_target
            .as_ref()
            .is_some_and(|target| target.kind.account.is_some());
        if !supports_accounts {
            return;
        }
        let request = self.desk.ask(at_duration(at), Command::Player(player));
        self.ladder.own_profile_request = Some(request);
        self.ladder.internal_requests.insert(request);
    }

    /// Handles Escape while the public player profile card modal is open.
    pub(super) fn on_player_card_key(&mut self, code: &str, down: bool) -> bool {
        if self.ladder.inspected.is_none() {
            return false;
        }
        if down && code == "Escape" {
            self.ladder.close_inspected();
            self.bump_dashboard_revision();
        }
        true
    }

    /// Handles `Event::Answered` for ladder queries, dropping any stale out-of-order reply.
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

    /// Handles `Event::Answered` for public profile card and own-profile sync requests.
    pub(super) fn on_player_answered(
        &mut self,
        request: RequestId,
        result: &Result<Answer, Fault>,
    ) -> bool {
        if let Some(inspected) = &mut self.ladder.inspected
            && inspected.request == Some(request)
        {
            inspected.request = None;
            match result {
                Ok(Answer::Player(card)) if card.player == inspected.player => {
                    inspected.nickname = card.nickname.clone();
                    inspected.card = Some(card.clone());
                    inspected.error = None;
                }
                Ok(Answer::Player(_)) => {
                    inspected.error = Some(fault_notice_token(FaultKind::ServiceFault));
                }
                Err(fault) => {
                    inspected.error = Some(fault_notice_token(fault.kind));
                }
                _ => {}
            }
            self.bump_dashboard_revision();
            return true;
        }
        if self.ladder.own_profile_request == Some(request) {
            self.ladder.own_profile_request = None;
            if let Ok(Answer::Player(card)) = result {
                self.ladder.own_card = Some(card.clone());
                self.bump_dashboard_revision();
            }
            return true;
        }
        matches!(result, Ok(Answer::Player(_)))
    }
}
