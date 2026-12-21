//! Built-in Panorama core/native tag registry and default C++ idle visibility
//! modeling for mounted stock subtrees.
//!
//! In Dota 2, C++ panel constructors initialize many native subtrees to hidden
//! or non-interactive until gameplay state activates them (e.g. `#multiunit`,
//! `#GuideBrowser`, `#PreGame` once `IsInGame` is active, inactive draft phase
//! screens, and unused overlays). Modeling those defaults here lets `gemdota2_ui`
//! mount the ENTIRE stock Panorama subtree without destructive XML pruning.
use crate::{Error, PanelId, Ui};

/// Checked-in tag -> layout path aliases for tags whose compiled layout has a
/// different root element name, styles-only layout, or runtime-chosen variants.
/// Verified equal to `gemdota2_cooker::closure::ALIAS_TAGS` in E2E tests.
pub const ALIAS_TAGS: &[(&str, &str)] = &[
    (
        "DOTAChatWheel",
        "panorama/layout/hud/dota_hud_chat_wheel.vxml_c",
    ),
    (
        "DOTAHudVersusScene",
        "panorama/layout/hud/versus/dota_hud_versus_scene_default.vxml_c",
    ),
    (
        "DOTAPurchaseButton",
        "panorama/layout/controls/control_purchase_button.vxml_c",
    ),
    ("DOTAScenePanel", "panorama/layout/scene_panel.vxml_c"),
    (
        "DOTATooltipNeutralItem",
        "panorama/layout/tooltips/tooltip_neutral_item.vxml_c",
    ),
    (
        "DOTAWagering",
        "panorama/layout/battle_pass/international2022/dota_hud_wagering.vxml_c",
    ),
];

/// Core Panorama engine panel types (built into Panorama, no standalone layout
/// required). Keep sorted alphabetically; verified equal to `closure::CORE_TAGS`.
pub const CORE_TAGS: &[&str] = &[
    "AsyncDataPanel",
    "Button",
    "Carousel",
    "CircularProgressBar",
    "Countdown",
    "DelayLoadList",
    "DropDown",
    "DropDownMenu",
    "EdgeScroller",
    "HorizontalScrollBar",
    "Image",
    "Label",
    "MovieCaptions",
    "MoviePanel",
    "PageManager",
    "Panel",
    "ProgressBar",
    "ProgressBarWithMiddle",
    "RadioButton",
    "RangeSlider",
    "Slider",
    "SlottedSlider",
    "SplitLabel",
    "TabButton",
    "TabContents",
    "TextButton",
    "TextEntry",
    "TextRun",
    "ToastManager",
    "ToggleButton",
    "TooltipContents",
    "UICanvas",
    "VerticalScrollBar",
];

/// Native C++ client widgets with no standalone `.vxml_c` panel template
/// (verified against Dota 7.42a build 7029 `libclient.so`). Keep sorted
/// alphabetically; verified equal to `closure::NATIVE_TAGS`.
pub const NATIVE_TAGS: &[&str] = &[
    "DOTAAbilityButton",
    "DOTAAbilityDetailsV2",
    "DOTAAbilityImage",
    "DOTABattleReportWidgetSmall",
    "DOTAChatLinesContainer",
    "DOTACoachRatingBadge",
    "DOTACoachRatingIcon",
    "DOTACoachRatingProgress",
    "DOTAContextMenuManager",
    "DOTACustomUIRoot",
    "DOTADashboardPopupManager",
    "DOTAEmoticon",
    "DOTAEventCrestImage",
    "DOTAFeedTimestamp",
    "DOTAGridlines",
    "DOTAGuildImage",
    "DOTAHUDHeroHealthBars",
    "DOTAHUDHeroIndicators",
    "DOTAHUDShopTextEntry",
    "DOTAHealthManaTicks",
    "DOTAHeroCardList",
    "DOTAHeroHealthBarTicks",
    "DOTAHeroImage",
    "DOTAHeroMovie",
    "DOTAHeroPickingCaptainsModeHeroPickOption",
    "DOTAHeroPickingCaptainsModeHeroSlot",
    "DOTAHeroPortrait",
    "DOTAHotkey",
    "DOTAItemImage",
    "DOTALeagueImage",
    "DOTAMinimap",
    "DOTAMultiUnitCanvas",
    "DOTAParticleScenePanel",
    "DOTAPlayerImage",
    "DOTAPortraitStatsClickRegion",
    "DOTAPreGameInventoryItem",
    "DOTAPreGameTeamItem",
    "DOTAQueryUnitGuts",
    "DOTAQueryUnitPortraitContainer",
    "DOTAScenePanel",
    "DOTASettingsCheckbox",
    "DOTASettingsEnumDropDown",
    "DOTASharedContentItem",
    "DOTASpectatorGameStatsPlayerRow",
    "DOTATeamCheersButton",
    "DOTATeamImage",
    "DOTATooltipManager",
    "DOTATrophyImage",
    "DOTAUGCImage",
    "DOTAUnitHeroBadge",
    "DOTAUserName",
    "DOTAUserRichPresence",
    "DOTAViolator",
    "DOTAVoiceChatCaption",
    "DOTAVoiceChatPlayer",
    "EconItemImage",
    "PopupSettingsRebornNavigationContainer",
    "PopupSettingsRebornSettingsBody",
];

/// Returns `true` if `tag` is a built-in Panorama core widget or verified C++
/// native widget that can mount without a `.vxml_c` template.
#[must_use]
pub fn is_known_builtin_tag(tag: &str) -> bool {
    CORE_TAGS.binary_search(&tag).is_ok() || NATIVE_TAGS.binary_search(&tag).is_ok()
}

/// Apply C++ constructor idle visibility and pointer-activity defaults for
/// Stock overlay tags inside in-game `DOTAHud` whose C++ constructors start permanently collapsed
/// and have no active controller during gameplay (`MatchHud` never opens them). Skipping their
/// child `.vxml_c` expansion inside in-game `DOTAHud` preserves the collapsed container panel
/// while avoiding mounting ~25,000 dead off-screen panels (`DOTAHudPreGame`, `DOTAGuideBrowser`,
/// spectator graphs, event banners, etc.). When any of these tags is mounted as its own root
/// (e.g., `DOTAHudPreGame` for `SelectionScreen`), its full stock subtree still expands normally.
pub(crate) fn is_permanently_collapsed_in_game_overlay(kind: &str) -> bool {
    matches!(
        kind,
        "DOTAGuideBrowser"
            | "DOTAHudPreGame"
            | "DOTAChatWheel"
            | "DOTAChatWheelBase"
            | "DOTAChatAutocomplete"
            | "DOTADarkCarnivalAugmentDetails"
            | "DOTAPingWheel"
            | "DOTAKillCam"
            | "DOTACombatLog"
            | "DOTASpectatorGraph"
            | "DOTASpectatorGameStats"
            | "DOTASpectatorListener"
            | "DOTASpectatorDVRControls"
            | "DOTACoachingControls"
            | "DOTAVoiceChat"
            | "DOTAHUDWKArcana"
            | "DOTAHUDCharms"
            | "DOTACameraman"
            | "DOTAHelpTipsManager"
            | "DOTAHUDContextualTips"
            | "DOTAHUDRelicProgress"
            | "DOTAHudItemBuild"
            | "DOTAHudSpectatorItemStats"
            | "DOTAHudHeroRelics"
            | "DOTAHudPlusStatus"
            | "DOTAHudBounty"
            | "DOTAHudTipNotification"
            | "DOTAHudVoiceChat"
            | "DOTAHudDiretide"
            | "DOTAHudEventScoreboard"
            | "DOTAHudVersusScene"
            | "DOTAWagering"
            | "DOTAHudGameEnd"
            | "DOTAHudShopGuides"
            | "DOTAShopGuides"
            | "DOTAHudKillStreak"
            | "DOTAHudMultiKillBanner"
            | "DOTAHudRoshanKillBanner"
            | "DOTAHudAegisStealBanner"
            | "DOTAHudHeroPick"
            | "DOTAHudStrategy"
            | "DOTAHudNewPlayer"
            | "DOTAHudCoach"
            | "DOTAHudOverwatch"
            | "DOTAHudItemPurchaseNotification"
            | "DOTAHudNeutralItemNotification"
            | "DOTAHudToastManager"
            | "DOTAMultiUnit"
            | "DOTAQueryUnit"
            | "DOTATalentChangedItem"
            | "DOTAHUDBigHealthBar"
            | "DOTAHUDHeroIndicators"
            | "DOTAFightRecap"
            | "DOTAHUDInspect"
            | "DOTAHUDTeleportTime"
            | "DOTAHUDGamePause"
            | "DOTAHudPaused"
            | "DOTAHudErrorMessage"
            | "DOTAHudOverlayMap"
            | "DOTAHudHeroDemo"
            | "DOTAHudNeutralItemPicker"
            | "DOTAHudAghsUpgradePicker"
            | "DOTAStash"
            | "DOTAHudStash"
            | "DOTAHudCursorCooldown"
    )
}

/// native widgets mounted inside full stock subtrees.
pub(crate) fn apply_defaults(ui: &mut Ui) -> Result<(), Error> {
    let root_kind = ui.panel(ui.root())?.kind.clone();
    let root_in_game = ui.panel(ui.root())?.classes.iter().any(|c| c == "IsInGame");

    let mut collapse: Vec<PanelId> = Vec::new();
    let mut no_pointer: Vec<PanelId> = Vec::new();
    let mut pass_through: Vec<PanelId> = Vec::new();

    for panel in ui.panels() {
        let kind = panel.kind.as_str();
        let id = panel.name.as_deref();

        // Full-screen manager containers pass pointer events through unless a child activates.
        if matches!(kind, "DOTATooltipManager" | "DOTAContextMenuManager") {
            no_pointer.push(panel.id);
        } else if kind == "DOTACustomUIRoot" {
            pass_through.push(panel.id);
        }

        // Native widgets whose C++ constructors start hidden until gameplay activates them.
        let hidden_overlay = is_permanently_collapsed_in_game_overlay(kind)
            || matches!(
                kind,
                "PopupManager"
                    | "DOTADashboardPopupManager"
                    | "DOTAGameEnd"
                    | "DOTAShopItemCombines"
            );
        if panel.id != ui.root() && hidden_overlay {
            // Keep DOTAHudPreGame visible when it IS the mounted root (HeroPick screen),
            // but collapse it when mounted as a child inside DOTAHud while IsInGame.
            if kind == "DOTAHudPreGame" && (panel.parent.is_none() || !root_in_game) {
                continue;
            }
            collapse.push(panel.id);
        }

        // Well-known native overlay IDs inside DOTAHud / DOTAHUDShop / DOTAScoreboard /
        // DOTAHudPreGame / DOTAHeroGridNew / DOTAChat that C++ constructs hidden.
        if root_kind == "DOTAHud"
            && matches!(
                id,
                Some(
                    "multiunit"
                        | "GuideBrowser"
                        | "GuideFlyout"
                        | "GuidesButton"
                        | "RequestSuggestion"
                        | "PopularItems"
                        | "ToggleMinimalShop"
                        | "ToggleShopFilter"
                        | "BuybackProtection"
                        | "ShopGuides"
                        | "OrdersContainer"
                        | "player_performance_container"
                        | "arcana_container"
                        | "stackable_side_panels"
                        | "splash_screen"
                        | "SpectatorToastManager"
                        | "PredictionToastManager"
                        | "BroadcastToastManager"
                        | "BountyToastManager"
                        | "NestedMenuButtons"
                        | "AbilityDraftHitBox"
                        | "BountyButton"
                        | "Bounties"
                        | "TipControls"
                        | "GiftControls"
                        | "BountyControls"
                        | "ArcanaContent"
                        | "PreGame"
                        | "stash"
                        | "stash_bg"
                        | "GridMainShop"
                        | "SearchResults"
                )
            )
        {
            collapse.push(panel.id);
        }

        if root_kind == "DOTAHudPreGame"
            && matches!(
                id,
                Some(
                    "HitBlocker"
                        | "SettingsButton"
                        | "FriendsAndFoes"
                        | "BattlePassContainer"
                        | "PlusChallengeContainer"
                        | "SetPreviewControls"
                        | "StrategyScreen"
                        | "PlayerDraftScreen"
                        | "TeamPicker"
                        | "WaitingForMapLoad"
                        | "ToGameTransition"
                        | "PreConnectContainer"
                        | "ConnectingLabelContainer"
                        | "ConnectionFailed"
                        | "NemesticeBG"
                        | "VersusScreen2"
                        | "SpectateHeroSelection"
                        | "AbilityDraft"
                        | "RandomConfirm"
                        | "DebugInfoBlock"
                        | "HeroPickViewStrategy"
                        | "BacktoHeroGrid"
                        | "RadiantCoachPlayer"
                        | "DireCoachPlayer"
                        | "NemesticeLogo"
                        | "MutationInfo"
                        | "PickedParticlesContainer"
                        | "EventLevelShield"
                        | "HeroBadge"
                        | "PlayerRank"
                        | "MVPLastGameImage"
                        | "NewPlayerIconPanel"
                        | "GuidePlayerIconPanel"
                        | "GuildTag"
                        | "HeroGameplayUpdatesAlert"
                        | "LaneGlows"
                        | "ChatHeaderPanel"
                        | "ParticipantArea"
                        | "ChatHelpPanel"
                        | "ChatTabOptions"
                        | "ChatEmoticonButton"
                        | "ChatTabReadyCheckButton"
                        | "ChatTabShareButton"
                        | "ChatTabHelpButton"
                        | "ChatOverlayPanel"
                        | "ChatFooter"
                        | "ChatTotalMissed"
                )
            )
        {
            collapse.push(panel.id);
        }

        // Stock DOTAHeroGridNew C++-managed status/event/edit overlays start collapsed.
        if matches!(
            id,
            Some(
                "LoadingOverlay"
                    | "FailedToLoadOverlay"
                    | "PlusRestrictedOverlay"
                    | "RolesOverlay"
                    | "MissingHeroesOverlay"
                    | "PlusCategory"
                    | "BattlePassCategory"
                    | "GuildCategory"
                    | "EventsCategory"
                    | "StickersCategory"
                    | "MonsterHunterContainer"
                    | "OverworldContainer"
                    | "EditModeControls"
                    | "EditCurrentConfigButton"
                    | "MonsterHunterHeroAtlasProgressionOverlay"
                    | "MonsterHunterHeroAtlasProgressionCheck"
                    | "BottomRightIcons"
                    | "NewHeroOverlay"
                    | "PlaytestHeroOverlay"
                    | "HeroBadgeStatus"
                    | "AssignedStickerContainer"
            )
        ) {
            collapse.push(panel.id);
        }
    }

    for id in no_pointer {
        ui.pointer_active(id, false)?;
    }
    for id in pass_through {
        ui.set_hittest(id, false)?;
    }
    for id in collapse {
        ui.set_visible(id, false)?;
    }
    Ok(())
}
