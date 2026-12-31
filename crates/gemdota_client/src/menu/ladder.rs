//! Live coordinator leaderboard queries, public player profile cards, own rating sync, and
//! incremental remote avatar fetching.
use super::{
    DashboardView, MenuStage, at_duration,
    avatar::{self, Avatar, AvatarCache, ServiceKey},
    fault_notice_token,
};
use gemdota_coordinator::{
    Answer, AvatarData, AvatarDelta, AvatarQuery, AvatarVersion, Command, Fault, FaultKind,
    Group as CoordinatorGroup, LadderPage, LadderRow as CoordinatorRow, Mode as CoordinatorMode,
    PlayerCard, PlayerId, RequestId,
};
use gemdota_engine::api::{Duration as EngineDuration, Instant};
use gemdota_ui::{
    Image as UiImage, PlayerText,
    menu::{
        LadderFilter, LadderRow, MAX_LADDER_ROWS, MAX_PLAYER_CARD_RATINGS, PlayerCardView,
        PlayerRatingRow,
    },
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    ops::Range,
};

/// Monotonic debounce pause after typing in the ladder prefix box before querying the service.
const SEARCH_DEBOUNCE_NANOS: u64 = 150_000_000;

/// Maximum concurrent in-flight `Command::Avatars` batches so coordinator queues stay bounded.
const MAX_CONCURRENT_AVATAR_BATCHES: usize = 4;

/// Maximum untrusted wire avatar PNGs decoded per frame so main-thread UI frames stay smooth.
pub(super) const MAX_AVATAR_DECODES_PER_FRAME: usize = 2;

/// Wait after the first refused avatar batch that omits `retry_after` (1 s), doubled by each
/// further refusal in a row.
const DEFAULT_AVATAR_RETRY_NANOS: u64 = 1_000_000_000;

/// Upper bound on every avatar retry wait, whether supplied by the coordinator or doubled (60 s).
const MAX_AVATAR_RETRY_NANOS: u64 = 60_000_000_000;

/// Doublings after which [`DEFAULT_AVATAR_RETRY_NANOS`] has reached [`MAX_AVATAR_RETRY_NANOS`].
const MAX_AVATAR_RETRY_DOUBLINGS: u32 = 6;

const _: () =
    assert!(DEFAULT_AVATAR_RETRY_NANOS << MAX_AVATAR_RETRY_DOUBLINGS >= MAX_AVATAR_RETRY_NANOS);

/// Wire avatar payload queued for budgeted per-frame PNG decoding.
pub(super) struct PendingAvatarDecode {
    pub service: ServiceKey,
    pub player: PlayerId,
    pub data: AvatarData,
}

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
    /// Index slice of [`Self::rows`] currently overlapping the `#LadderRows` viewport.
    pub visible_range: Range<usize>,
    /// Accounts already checked for avatar updates within the current ladder snapshot.
    pub avatars_checked: BTreeSet<PlayerId>,
    /// In-flight `Command::Avatars` batches tagged by service key, as they were asked: an entry
    /// asked about by its cached version can be evicted before the reply calls it unchanged.
    pub avatar_requests: BTreeMap<RequestId, (ServiceKey, Vec<AvatarQuery>)>,
    /// Deduplicated accounts awaiting batched `Command::Avatars` dispatch.
    pub avatar_queue: VecDeque<PlayerId>,
    /// Earliest monotonic instant at which another `Command::Avatars` batch may be sent after a fault.
    pub avatar_retry_after: Option<Instant>,
    /// Waits in a row that ended in another refusal without `retry_after`.
    pub avatar_refusals: u32,
    /// Wire avatar payloads waiting for budgeted per-frame PNG decoding.
    pub pending_avatar_decodes: VecDeque<PendingAvatarDecode>,
    /// Frame that has spent its [`MAX_AVATAR_DECODES_PER_FRAME`]; a host may step it twice.
    pub decoded_at: Option<Instant>,
    /// In-flight own `Command::SetAvatar` requests to refresh cached version on `Answer::Done`.
    pub own_avatar_set_requests: BTreeSet<RequestId>,
    /// In-flight own `Command::RemoveAvatar` requests to clear cached entry on `Answer::Done`.
    pub own_avatar_remove_requests: BTreeSet<RequestId>,
}

impl LadderState {
    #[cfg(feature = "snapshot")]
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
        self.visible_range = 0..0;
        self.avatars_checked.clear();
        self.avatar_requests.clear();
        self.avatar_queue.clear();
        self.avatar_retry_after = None;
        self.avatar_refusals = 0;
        self.pending_avatar_decodes.clear();
        self.decoded_at = None;
    }

    pub fn on_service_change(&mut self, on_ladder_page: bool) {
        self.pending_request = None;
        self.search_due = None;
        self.needs_refresh = on_ladder_page;
        self.inspected = None;
        self.own_profile_request = None;
        self.own_card = None;
        self.visible_range = 0..0;
        self.avatars_checked.clear();
        self.avatar_requests.clear();
        self.avatar_queue.clear();
        self.avatar_retry_after = None;
        self.avatar_refusals = 0;
        self.pending_avatar_decodes.clear();
        self.decoded_at = None;
        self.own_avatar_set_requests.clear();
        self.own_avatar_remove_requests.clear();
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
        self.visible_range = 0..self.players.len().min(avatar::MAX_VISIBLE_LADDER_AVATARS);
        self.avatars_checked.clear();
    }

    pub fn update_visible_range(&mut self, range: Range<usize>) -> bool {
        let end = range.end.min(self.players.len()).min(
            range
                .start
                .saturating_add(avatar::MAX_VISIBLE_LADDER_AVATARS),
        );
        let start = range.start.min(end);
        let bounded = start..end;
        if self.visible_range == bounded {
            return false;
        }
        self.visible_range = bounded;
        true
    }

    fn is_avatar_pending(&self, service: &ServiceKey, player: PlayerId) -> bool {
        self.avatar_queue.contains(&player)
            || self
                .avatar_requests
                .values()
                .any(|(_, batch)| batch.iter().any(|query| query.player == player))
            || self
                .pending_avatar_decodes
                .iter()
                .any(|item| item.service == *service && item.player == player)
    }

    pub fn queue_avatar(&mut self, service: &ServiceKey, player: PlayerId) {
        if !self.is_avatar_pending(service, player) {
            self.avatar_queue.push_back(player);
        }
    }

    pub fn enqueue_avatar_decode(
        &mut self,
        service: ServiceKey,
        player: PlayerId,
        data: AvatarData,
    ) {
        self.pending_avatar_decodes
            .retain(|item| !(item.service == service && item.player == player));
        self.pending_avatar_decodes.push_back(PendingAvatarDecode {
            service,
            player,
            data,
        });
    }

    #[must_use]
    pub fn displayed_rows_with_avatars(
        &self,
        service: Option<&ServiceKey>,
        cache: &AvatarCache,
    ) -> Vec<LadderRow> {
        if !self.from_service {
            let looked_for = self.search.trim().to_lowercase();
            return self
                .rows
                .iter()
                .filter(|row| {
                    looked_for.is_empty()
                        || row.player.as_str().to_lowercase().contains(&looked_for)
                })
                .take(MAX_LADDER_ROWS)
                .cloned()
                .collect();
        }
        let mut rows: Vec<LadderRow> = self.rows.iter().take(MAX_LADDER_ROWS).cloned().collect();
        if let Some(svc) = service {
            for (offset, row_idx) in self
                .visible_range
                .clone()
                .enumerate()
                .take(avatar::MAX_VISIBLE_LADDER_AVATARS)
            {
                if let (Some(row), Some(&player)) =
                    (rows.get_mut(row_idx), self.players.get(row_idx))
                    && cache.get(svc, player).is_some()
                {
                    row.avatar = avatar::image(avatar::LADDER_CELL_BASE + offset);
                }
            }
        }
        rows
    }

    #[must_use]
    pub fn own_row_with_avatar(
        &self,
        service: Option<&ServiceKey>,
        cache: &AvatarCache,
    ) -> Option<LadderRow> {
        let mut row = self.own.clone()?;
        if let (Some(svc), Some(player)) = (service, self.own_player)
            && cache.get(svc, player).is_some()
        {
            row.avatar = avatar::image(avatar::LADDER_OWN_CELL);
        }
        Some(row)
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
        avatar: None,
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

    /// Service key scoping remote avatar lookups when authenticated on an avatar-capable service.
    #[must_use]
    pub(super) fn active_avatar_service_key(&self) -> Option<ServiceKey> {
        self.logged_in_me.as_ref()?;
        let target = self
            .active_target
            .as_ref()
            .filter(|t| t.kind.account.is_some_and(|a| a.has_avatar))?;
        Some(ServiceKey::new(target.kind.id, &target.address))
    }

    /// Synced remote avatar image for the signed-in account when no local avatar override is set.
    #[must_use]
    pub(super) fn own_remote_avatar_image(&self) -> Option<UiImage> {
        if self.accounts.profile().avatar.is_some() {
            return None;
        }
        let service = self.active_avatar_service_key()?;
        let player = self.logged_in_me.as_ref()?.player;
        self.avatar_cache.get(&service, player)?;
        avatar::image(avatar::OWN_REMOTE_CELL)
    }

    /// Avatar sheet image for the currently inspected public player profile card, if decoded.
    #[must_use]
    pub(super) fn inspected_avatar_image(&self) -> Option<UiImage> {
        let service = self.active_avatar_service_key()?;
        let inspected = self.ladder.inspected.as_ref()?;
        self.avatar_cache.get(&service, inspected.player)?;
        avatar::image(avatar::CARD_CELL)
    }

    /// Collects all decoded remote avatars to pack into the dynamic avatar sheet for this frame.
    pub(super) fn collect_remote_sheet_avatars<'a>(
        service: Option<&ServiceKey>,
        has_local_own_avatar: bool,
        me_player: Option<PlayerId>,
        ladder: &LadderState,
        cache: &'a AvatarCache,
    ) -> Vec<(usize, &'a Avatar)> {
        let Some(service) = service else {
            return Vec::new();
        };
        let mut cells = Vec::new();
        if !has_local_own_avatar
            && let Some(player) = me_player
            && let Some(av) = cache.get(service, player)
        {
            cells.push((avatar::OWN_REMOTE_CELL, av));
        }
        if let Some(inspected) = &ladder.inspected
            && let Some(av) = cache.get(service, inspected.player)
        {
            cells.push((avatar::CARD_CELL, av));
        }
        if let Some(own_player) = ladder.own_player
            && let Some(av) = cache.get(service, own_player)
        {
            cells.push((avatar::LADDER_OWN_CELL, av));
        }
        if ladder.from_service {
            for (offset, row_idx) in ladder
                .visible_range
                .clone()
                .enumerate()
                .take(avatar::MAX_VISIBLE_LADDER_AVATARS)
            {
                if let Some(&player) = ladder.players.get(row_idx)
                    && let Some(av) = cache.get(service, player)
                {
                    cells.push((avatar::LADDER_CELL_BASE + offset, av));
                }
            }
        }
        cells
    }

    /// Touches every currently displayed remote avatar in the LRU cache so scrolling or incoming
    /// batches never evict avatars presently visible on screen.
    pub(super) fn touch_visible_avatars(&mut self) {
        let Some(service) = self.active_avatar_service_key() else {
            return;
        };
        if let Some(me) = &self.logged_in_me {
            self.avatar_cache.touch(&service, me.player);
        }
        if let Some(inspected) = &self.ladder.inspected {
            self.avatar_cache.touch(&service, inspected.player);
        }
        if let Some(own_player) = self.ladder.own_player {
            self.avatar_cache.touch(&service, own_player);
        }
        if self.ladder.from_service {
            for row_idx in self
                .ladder
                .visible_range
                .clone()
                .take(avatar::MAX_VISIBLE_LADDER_AVATARS)
            {
                if let Some(&player) = self.ladder.players.get(row_idx) {
                    self.avatar_cache.touch(&service, player);
                }
            }
        }
    }

    /// Decodes at most [`MAX_AVATAR_DECODES_PER_FRAME`] queued wire avatars per frame and clears
    /// checked marks for any active-service entries evicted from the LRU cache.
    pub(super) fn pump_avatar_decodes(&mut self, at: Instant) {
        let Some(active_service) = self.active_avatar_service_key() else {
            self.ladder.pending_avatar_decodes.clear();
            return;
        };
        if self.ladder.decoded_at == Some(at) || self.ladder.pending_avatar_decodes.is_empty() {
            return;
        }
        self.ladder.decoded_at = Some(at);
        let mut decoded_now = 0;
        let mut changed = false;
        while decoded_now < MAX_AVATAR_DECODES_PER_FRAME {
            let Some(next) = self.ladder.pending_avatar_decodes.pop_front() else {
                break;
            };
            if next.service != active_service {
                continue;
            }
            if self.avatar_cache.version(&active_service, next.player) == Some(next.data.version) {
                self.avatar_cache.touch(&active_service, next.player);
                continue;
            }
            self.touch_visible_avatars();
            let (entry_changed, evicted) =
                self.avatar_cache
                    .insert_wire(next.service, next.player, &next.data);
            for (evicted_service, evicted_player) in evicted {
                if evicted_service == active_service {
                    self.ladder.avatars_checked.remove(&evicted_player);
                }
            }
            changed |= entry_changed;
            decoded_now += 1;
        }
        if changed {
            self.bump_dashboard_revision();
        }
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

    /// Enqueues currently visible Ladder players and dispatches bounded conditional
    /// `Command::Avatars` batches (at most `MAX_AVATAR_BATCH` per call).
    pub(super) fn flush_avatar_requests(&mut self, at: Instant) {
        let Some(service) = self.active_avatar_service_key() else {
            return;
        };
        if self.ladder.avatar_retry_after.is_some_and(|due| at < due) {
            return;
        }
        self.ladder.avatar_retry_after = None;
        if self.view == DashboardView::Ladder && self.ladder.from_service {
            if self.ladder.visible_range.is_empty() && !self.ladder.players.is_empty() {
                let end = self
                    .ladder
                    .players
                    .len()
                    .min(avatar::MAX_VISIBLE_LADDER_AVATARS);
                self.ladder.visible_range = 0..end;
            }
            let visible: Vec<PlayerId> = self
                .ladder
                .visible_range
                .clone()
                .filter_map(|idx| self.ladder.players.get(idx).copied())
                .chain(self.ladder.own_player)
                .collect();
            for player in visible {
                if self.ladder.avatars_checked.insert(player) {
                    self.ladder.queue_avatar(&service, player);
                }
            }
        }
        while !self.ladder.avatar_queue.is_empty()
            && self.ladder.avatar_requests.len() < MAX_CONCURRENT_AVATAR_BATCHES
        {
            let mut batch = Vec::with_capacity(avatar::MAX_AVATAR_BATCH);
            while batch.len() < avatar::MAX_AVATAR_BATCH {
                let Some(player) = self.ladder.avatar_queue.pop_front() else {
                    break;
                };
                if !batch.contains(&player) {
                    batch.push(player);
                }
            }
            if batch.is_empty() {
                break;
            }
            let queries: Vec<AvatarQuery> = batch
                .iter()
                .map(|&player| AvatarQuery {
                    player,
                    cached: self.avatar_cache.version(&service, player),
                })
                .collect();
            let command = Command::Avatars(queries.clone());
            let request = self.desk.ask(at_duration(at), command);
            self.ladder.internal_requests.insert(request);
            self.ladder
                .avatar_requests
                .insert(request, (service.clone(), queries));
        }
    }

    fn sync_card_avatar_version(
        &mut self,
        at: Instant,
        player: PlayerId,
        version: Option<AvatarVersion>,
    ) {
        let Some(service) = self.active_avatar_service_key() else {
            return;
        };
        match version {
            None => {
                self.ladder
                    .pending_avatar_decodes
                    .retain(|item| !(item.service == service && item.player == player));
                if self.avatar_cache.remove(&service, player) {
                    self.bump_dashboard_revision();
                }
            }
            Some(ver) => {
                if self.avatar_cache.version(&service, player) == Some(ver) {
                    self.avatar_cache.touch(&service, player);
                } else {
                    self.ladder.queue_avatar(&service, player);
                    self.flush_avatar_requests(at);
                }
            }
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
        at: Instant,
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
                self.flush_avatar_requests(at);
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
        at: Instant,
        request: RequestId,
        result: &Result<Answer, Fault>,
    ) -> bool {
        if let Some(inspected) = &mut self.ladder.inspected
            && inspected.request == Some(request)
        {
            inspected.request = None;
            let mut sync_avatar = None;
            match result {
                Ok(Answer::Player(card)) if card.player == inspected.player => {
                    inspected.nickname = card.nickname.clone();
                    inspected.card = Some(card.clone());
                    inspected.error = None;
                    sync_avatar = Some((card.player, card.avatar));
                }
                Ok(Answer::Player(_)) => {
                    inspected.error = Some(fault_notice_token(FaultKind::ServiceFault));
                }
                Err(fault) => {
                    inspected.error = Some(fault_notice_token(fault.kind));
                }
                _ => {}
            }
            if let Some((player, version)) = sync_avatar {
                self.sync_card_avatar_version(at, player, version);
            }
            self.bump_dashboard_revision();
            return true;
        }
        if self.ladder.own_profile_request == Some(request) {
            self.ladder.own_profile_request = None;
            if let Ok(Answer::Player(card)) = result
                && self.logged_in_me.as_ref().map(|me| me.player) == Some(card.player)
            {
                let (player, version) = (card.player, card.avatar);
                self.ladder.own_card = Some(card.clone());
                self.sync_card_avatar_version(at, player, version);
                self.bump_dashboard_revision();
            }
            return true;
        }
        matches!(result, Ok(Answer::Player(_)))
    }

    /// Applies a completed `Command::Avatars` batch to the service-scoped bounded LRU cache
    /// (queuing PNG decoding under the per-frame budget) or schedules a retry on fault.
    pub(super) fn on_avatars_answered(
        &mut self,
        at: Instant,
        request: RequestId,
        result: &Result<Answer, Fault>,
    ) -> bool {
        let Some((service, queried)) = self.ladder.avatar_requests.remove(&request) else {
            return matches!(result, Ok(Answer::Avatars(_)));
        };
        if self.active_avatar_service_key().as_ref() != Some(&service) {
            return true;
        }
        match result {
            Ok(Answer::Avatars(deltas)) => {
                self.ladder.avatar_refusals = 0;
                self.apply_avatar_deltas(&service, &queried, deltas);
            }
            Err(fault) => self.on_avatar_batch_fault(at, &service, &queried, fault),
            _ => {}
        }
        true
    }

    /// Queues new pictures for decoding, drops removed ones, and keeps those called unchanged.
    fn apply_avatar_deltas(
        &mut self,
        service: &ServiceKey,
        queried: &[AvatarQuery],
        deltas: &[AvatarDelta],
    ) {
        let asked: BTreeSet<PlayerId> = queried.iter().map(|query| query.player).collect();
        let mut updated = BTreeSet::new();
        let mut removed_any = false;
        for delta in deltas.iter().filter(|delta| asked.contains(&delta.player)) {
            let player = delta.player;
            updated.insert(player);
            match &delta.avatar {
                Some(data) if self.avatar_cache.version(service, player) == Some(data.version) => {
                    self.avatar_cache.touch(service, player);
                }
                Some(data) => {
                    self.ladder
                        .enqueue_avatar_decode(service.clone(), player, data.clone());
                }
                None => {
                    self.ladder
                        .pending_avatar_decodes
                        .retain(|item| !(item.service == *service && item.player == player));
                    removed_any |= self.avatar_cache.remove(service, player);
                }
            }
        }
        let mut evicted = Vec::new();
        for query in queried.iter().filter(|q| !updated.contains(&q.player)) {
            self.avatar_cache.touch(service, query.player);
            let is_gone = self.avatar_cache.version(service, query.player).is_none();
            if query.cached.is_some() && is_gone {
                evicted.push(query.player);
            }
        }
        self.forget_checked_avatars(service, &evicted);
        if removed_any {
            self.bump_dashboard_revision();
        }
    }

    /// Lets the avatars of `players` be asked for again: those of visible ladder rows with the next
    /// frame, and those of an open profile card or the signed-in account at once.
    fn forget_checked_avatars(&mut self, service: &ServiceKey, players: &[PlayerId]) {
        let inspected = self.ladder.inspected.as_ref().map(|card| card.player);
        let own_card = self.ladder.own_card.as_ref();
        let own = own_card
            .filter(|card| card.avatar.is_some())
            .map(|card| card.player);
        for &player in players {
            self.ladder.avatars_checked.remove(&player);
            if inspected == Some(player) || own == Some(player) {
                self.ladder.queue_avatar(service, player);
            }
        }
    }

    fn on_avatar_batch_fault(
        &mut self,
        at: Instant,
        service: &ServiceKey,
        queried: &[AvatarQuery],
        fault: &Fault,
    ) {
        let running = self.ladder.avatar_retry_after.filter(|&due| at < due);
        let wait_nanos = match fault.retry_after {
            Some(wait) => u64::try_from(wait.as_nanos()).unwrap_or(u64::MAX).max(1),
            // Batches refused together are one refusal, which has its wait.
            None if running.is_some() => 0,
            None => {
                let doublings = self.ladder.avatar_refusals.min(MAX_AVATAR_RETRY_DOUBLINGS);
                self.ladder.avatar_refusals = doublings + 1;
                DEFAULT_AVATAR_RETRY_NANOS << doublings
            }
        };
        let wait = EngineDuration::from_nanos(wait_nanos.min(MAX_AVATAR_RETRY_NANOS));
        if let Ok(due) = at.after(wait) {
            self.ladder.avatar_retry_after = running.max(Some(due));
        }
        let players: Vec<PlayerId> = queried.iter().map(|query| query.player).collect();
        self.forget_checked_avatars(service, &players);
    }

    /// Synchronizes own cached remote avatar when `SetAvatar` or `RemoveAvatar` completes.
    pub(super) fn on_own_avatar_answered(
        &mut self,
        at: Instant,
        request: RequestId,
        result: &Result<Answer, Fault>,
    ) {
        let was_set = self.ladder.own_avatar_set_requests.remove(&request);
        let was_remove = self.ladder.own_avatar_remove_requests.remove(&request);
        if (!was_set && !was_remove) || result.is_err() {
            return;
        }
        let (Some(service), Some(player)) = (
            self.active_avatar_service_key(),
            self.logged_in_me.as_ref().map(|me| me.player),
        ) else {
            return;
        };
        self.avatar_cache.remove(&service, player);
        self.ladder.avatars_checked.remove(&player);
        if was_remove && let Some(own_card) = &mut self.ladder.own_card {
            own_card.avatar = None;
        }
        if was_set {
            self.request_own_profile(at, player);
        }
        self.bump_dashboard_revision();
    }
}
