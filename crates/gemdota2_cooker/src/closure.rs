//! Automatic transitive Panorama closure walker spanning all mounted VPK layers
//! (`overlay -> dota -> core`). Replaces manual layout/stylesheet lists with
//! checked-in dynamic-root and tag-classification tables where every unclassified
//! tag and every missing layout, stylesheet, or image is a hard cook error.
use super::{Install, Plan, install::compiled};
use crate::{Error, Result};
use gemdota2_assets::NamedPath;
use heatel::{
    Budget, Resource,
    panorama::{Layout, Panel, SourceKind, layout_from_resource, read_style, source_from_resource},
};
use std::collections::{BTreeMap, BTreeSet};

const MAX_CLOSURE_LAYOUTS: usize = 4096;
const MAX_CLOSURE_STYLESHEETS: usize = 8192;
const MAX_SVG_DIM: u32 = 2048;

/// Stock Dota 7029 Hero Demo addon HUD layout (loose under `dota_addons/hero_demo/`).
pub const HERO_DEMO_HUD_LAYOUT_PATH: &str = "panorama/layout/custom_game/hud_hero_demo.vxml_c";

/// Minimal static screen roots; everything referenced inside them (including
/// `<DOTAHudPreGame>` inside `<DOTAHud>`) is discovered transitively.
pub const STATIC_ROOTS: &[&str] = &["DOTAHud", "PopupSettingsReborn", "DOTADashboard"];

/// Core engine and path-addressed dynamic roots whose layouts live in `core` or
/// cannot be reached solely by walking custom child tags from `STATIC_ROOTS`.
pub const DYNAMIC_ROOT_PATHS: &[(&str, &str)] = &[
    (
        "panorama/layout/tooltips/tooltip_base.vxml_c",
        "core tooltip frame",
    ),
    (
        "panorama/layout/tooltips/tooltip_text.vxml_c",
        "core UIShowTextTooltip body",
    ),
    (
        "panorama/layout/tooltips/tooltip_title_text.vxml_c",
        "core UIShowTitleTextTooltip body",
    ),
    (
        "panorama/layout/tooltips/tooltip_title_image_text.vxml_c",
        "core UIShowTitleImageTextTooltip body",
    ),
    (
        "panorama/layout/tooltips/tooltip_hero_card.vxml_c",
        "tooltip that C++ shows over a card of DOTAHeroGridNew",
    ),
    (
        "panorama/layout/tooltips/tooltip_hero_stats.vxml_c",
        "tooltip that C++ shows over a picture of DOTAUIHeroPicker",
    ),
    (
        "panorama/layout/tooltips/tooltip_neutral_crafting.vxml_c",
        "tooltip that C++ shows over the Madstone counter",
    ),
    (
        "panorama/layout/popups/popup_manager.vxml_c",
        "core PopupManager",
    ),
    (
        "panorama/layout/context_menus/context_menu_base.vxml_c",
        "core ContextMenuBase",
    ),
    (
        "panorama/layout/hud/dota_hud_stat_branch.vxml_c",
        "HUD StatBranchDrawer child",
    ),
    (
        "panorama/layout/dashboard_background_default.vxml_c",
        "Dashboard default background",
    ),
    (
        "panorama/layout/dashboard_tabs_heroes.vxml_c",
        "Dashboard Hero Showcase secondary navigation bar",
    ),
];

/// Dynamically spawned C++ roots (C++-populated container rows, tooltips,
/// context menus, toasts, and dashboard pages) not directly referenced as XML
/// child tags inside `STATIC_ROOTS`.
pub const DYNAMIC_ROOT_TAGS: &[(&str, &str)] = &[
    // C++-filled HUD & Draft containers
    ("DOTATopBarPlayer", "C++ child of DOTATopBar"),
    ("DOTASpellCardRow", "C++ child of DOTASpellCard"),
    (
        "DOTAAbilityPanel",
        "C++ child of DOTAAbilityList & DOTAInventory",
    ),
    ("DOTABuff", "C++ child of DOTABuffList"),
    ("DOTAHeroDisplayRow", "C++ child of DOTAHeroDisplay"),
    ("DOTAShopItem", "C++ child of DOTAHUDShop / DOTAQuickBuy"),
    ("DOTAShopItemCombines", "C++ child of DOTAHUDShop"),
    ("DOTAScoreboardPlayer", "C++ child of DOTAScoreboard"),
    ("DOTACombatEventRow", "C++ child of DOTACombatEvents"),
    ("DOTAGameEnd", "C++ child of GameEndContainer"),
    ("DOTAHeroGridNew", "PreGame & Dashboard hero grid"),
    ("DOTAHeroInspect", "PreGame & Dashboard hero inspect"),
    ("DOTASimpleHeroDescription", "PreGame hero description"),
    (
        "DOTAHudHeroPickingPlayer",
        "C++ child of PreGame team headers",
    ),
    (
        "DOTAHeroPickingCaptainsModePicksBans",
        "PreGame Captains Mode draft panel",
    ),
    ("DOTAHeroPickingMinimap", "PreGame lane minimap"),
    ("DOTAHeroPickingTeamComposition", "PreGame team composition"),
    // C++-spawned HUD tooltips
    ("DOTATooltipAbility", "ability & item hover tooltip"),
    (
        "DOTAAbilityDetails",
        "child details inside DOTATooltipAbility",
    ),
    ("DOTATooltipBuff", "buff/debuff hover tooltip"),
    ("DOTATooltipGold", "gold & buyback hover tooltip"),
    ("DOTATooltipGlyph", "glyph hover tooltip"),
    ("DOTATooltipRadar", "scan/radar hover tooltip"),
    ("DOTATooltipUnitDamageArmor", "portrait/stats hover tooltip"),
    (
        "DOTATooltipAghsStatus",
        "Aghanim scepter/shard hover tooltip",
    ),
    ("DOTATooltipInnate", "innate ability hover tooltip"),
    ("DOTATooltipStatBranch", "talent branch hover tooltip"),
    ("DOTATooltipRoshanTimer", "Roshan timer hover tooltip"),
    ("DOTATooltipTormentorTimer", "Tormentor timer hover tooltip"),
    (
        "DOTATooltipTopBarUltimate",
        "top bar ultimate hover tooltip",
    ),
    ("DOTATooltipRune", "rune hover tooltip"),
    ("DOTATooltipHeroAttribute", "hero attribute hover tooltip"),
    (
        "DOTATooltipHeroAllAttributes",
        "universal attribute hover tooltip",
    ),
    ("DOTATooltipUnitBounty", "unit bounty hover tooltip"),
    ("DOTATooltipHeroXPRange", "hero XP hover tooltip"),
    ("DOTATooltipNeutralItem", "neutral item hover tooltip"),
    // C++-spawned context menus & toasts
    ("DOTACourierContextMenu", "courier right-click context menu"),
    (
        "DOTAContextMenuInventoryItem",
        "inventory item right-click context menu",
    ),
    (
        "DOTAContextMenuShopItem",
        "shop item right-click context menu",
    ),
    (
        "DOTACourierLeftFountainToast",
        "courier left fountain toast",
    ),
    (
        "DOTASpecCourierKilledToast",
        "spectator courier killed toast",
    ),
    // Dashboard & Lobby dynamic pages/rows
    ("DOTAHeroesPage", "Dashboard Heroes Grid page"),
    ("DOTAHeroPageNewV2", "Dashboard Hero Showcase page"),
    (
        "DOTAProfileBattleStatsPage",
        "Dashboard profile dock source",
    ),
    (
        "DOTAProfileHeroStatsPage",
        "Dashboard profile page with the matches played",
    ),
    ("DOTAWatchDownloadsPage", "Dashboard page of the replays"),
    (
        "DOTAWatchDownloadsElement",
        "row of the page of the replays",
    ),
    (
        "DOTAContextMenuDemoMode",
        "map selector beside the demo button of a hero",
    ),
    ("DOTAAvatarImage", "Dashboard & lobby avatar image"),
    ("DOTALobbyBrowser", "source of the filters of the lobbies"),
    (
        "DOTACustomGamesLobbyListPage",
        "page of the lobbies, which looks as that of the arcade",
    ),
    ("DOTACustomLobbyList", "table of the lobbies"),
    ("DOTACustomLobbyListRow", "row of the table of the lobbies"),
    ("DOTALobby", "Lobby room page"),
    ("DOTALobbyPlayerRow", "Lobby room player row"),
    ("PopupLobbySettings", "Lobby settings dialog"),
    (
        "PopupLobbyPassword",
        "dialog that asks for the address of a server",
    ),
];

/// Checked-in tag -> layout path aliases for tags whose compiled layout has a
/// different root element name, styles-only layout, or runtime-chosen variants.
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
/// required when referenced as a child tag). Keep sorted alphabetically.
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

/// Native C++ client widgets that have no standalone `.vxml_c` panel template
/// (each verified as a registered class name in Dota 7.42a build 7029 `libclient.so`).
/// Keep sorted alphabetically.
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

/// Stock Dota images referenced exclusively by gemdota's custom dashboard menu
/// pages (`crates/gemdota2_ui/assets/menu/*`), not by stock Dota layouts.
pub const CUSTOM_MENU_IMAGE_PATHS: &[&str] = &[
    "panorama/images/textures/playtabbg_bots_psd.vtex_c",
    "panorama/images/textures/playtabbg_normal_psd.vtex_c",
    "panorama/images/textures/playtabbg_1v1_psd.vtex_c",
    "panorama/images/textures/playtabbg_ranked_psd.vtex_c",
    "panorama/images/backgrounds/background_play_button_2x_png.vtex_c",
    "panorama/images/control_icons/24px/caret_down.vsvg_c",
    "panorama/images/control_icons/x_close_grey_psd.vtex_c",
    "panorama/images/masks/softedge_box_png.vtex_c",
    "panorama/images/textures/miniprofile_rock_psd.vtex_c",
    "panorama/images/textures/miniprofile_rock_darker_psd.vtex_c",
    "panorama/images/custom_game/empty_slot_avatar_png.vtex_c",
    "panorama/images/logos/dota_logo_psd.vtex_c",
];

/// Stock Dota 7029 world-space overhead healthbar art used natively by
/// `CDotaHealthBarsLayerRenderer` (`healthbar_sheet.vtex_c` + notched creep SVGs).
pub const WORLD_HEALTHBAR_IMAGE_PATHS: &[(&str, Option<[u32; 2]>)] = &[
    (
        gemdota2_assets::dota_7029_constants::CREEP_HEALTHBAR_BG_PATH,
        Some([84, 14]),
    ),
    (
        gemdota2_assets::dota_7029_constants::CREEP_HEALTHBAR_FG_PATH,
        Some([84, 14]),
    ),
    (
        gemdota2_assets::dota_7029_constants::WORLD_HEALTHBAR_SHEET_PATH,
        None,
    ),
];

/// Stock Dota 7029 HUD buff & innate spellicon paths (`pak01_dir.vpk`) used for map-rule buffs
/// (fountain aura, tower protection, backdoor protection, Glyph, outpost guard) and innate fallback.
pub const HUD_BUFF_ICON_PATHS: &[&str] = &[
    gemdota2_assets::dota_7029_constants::MAP_RULE_FOUNTAIN_ICON_PATH,
    gemdota2_assets::dota_7029_constants::MAP_RULE_TOWER_GUARD_ICON_PATH,
    gemdota2_assets::dota_7029_constants::MAP_RULE_BACKDOOR_ICON_PATH,
    gemdota2_assets::dota_7029_constants::MAP_RULE_FORTIFIED_ICON_PATH,
    gemdota2_assets::dota_7029_constants::MAP_RULE_OUTPOST_ICON_PATH,
    gemdota2_assets::dota_7029_constants::INNATE_ABILITY_ICON_PATH,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TagClass<'a> {
    Layout(&'a str),
    Native,
    Core,
}

pub const ROOT_DASHBOARD: u8 = 1 << 0;
pub const ROOT_SETTINGS: u8 = 1 << 1;
pub const ROOT_HUD: u8 = 1 << 2;
pub const ROOT_CORE: u8 = 1 << 3;
pub const ROOT_HERO_PICK: u8 = 1 << 4;
/// Inactive seasonal/event/battlepass/compendium/versus/ability_draft sub-layouts and styles.
pub const ROOT_EXTRAS: u8 = 1 << 5;
/// Shared HUD + Hero Showcase ability tooltip assets stored in `hud_icons`.
pub const ROOT_TOOLTIPS: u8 = 1 << 6;
/// Pre-loading screen background & vignette stored in `boot` so Menu, Match, and Replay boots all have them.
pub const ROOT_BOOT: u8 = 1 << 7;

/// Out-of-scope Valve Dota Plus, Armory, Cosmetics, Guides, and Sticker widgets stripped
/// from `DOTAHeroPageNewV2` in `gemdota2_ui/src/menu/dashboard.rs` (G34).
const PRUNED_HERO_PAGE_TAGS: &[&str] = &[
    "DOTACosmeticPicker",
    "DOTAGuideBrowser",
    "DOTAHeroBadge",
    "DOTAHeroModelOverlay",
    "DOTALoadoutHeroStatsPlusV2",
    "DOTALoadoutHeroStatsV2",
    "DOTAPersonaSelector",
    "DOTAPlusHeroPageV2",
    "DOTASetPreviewControls",
    "DOTAUIEconSetPreview",
    "DOTAUIHeroPatchNotesHistory",
];

/// Valve's ranks, cups, facets and tables of statistics, which `gemdota2_ui/src/menu/profile.rs` leaves
/// out of `DOTAProfileHeroStatsPage` (G34).
const PRUNED_PROFILE_PAGE_TAGS: &[&str] = &[
    "DOTABattleCupVictoryIcon",
    "DOTAFacetIcon",
    "DOTAHeroMovie",
    "DOTARankBadge",
    "DOTAShowcaseBackground",
    "DOTASortHeader",
    "DOTATrophyImage",
];

/// What the dashboard takes out of the layout at this path.
fn pruned_tags(path: &str) -> &'static [&'static str] {
    match path {
        "panorama/layout/dashboard_page_hero_new_v2.vxml_c" => PRUNED_HERO_PAGE_TAGS,
        "panorama/layout/dashboard_page_profile_hero_stats.vxml_c" => PRUNED_PROFILE_PAGE_TAGS,
        _ => &[],
    }
}

// `binary_search` over `pruned_tags` requires strict ascending ASCII order.
const fn assert_sorted(tags: &[&str]) {
    let mut i = 1;
    while i < tags.len() {
        let a = tags[i - 1].as_bytes();
        let b = tags[i].as_bytes();
        let mut j = 0;
        let min_len = if a.len() < b.len() { a.len() } else { b.len() };
        let mut ordered = false;
        let mut decided = false;
        while j < min_len {
            if a[j] != b[j] {
                ordered = a[j] < b[j];
                decided = true;
                break;
            }
            j += 1;
        }
        if !decided {
            ordered = a.len() < b.len();
        }
        assert!(ordered, "pruned tags must stay strictly sorted");
        i += 1;
    }
}
const _: () = assert_sorted(PRUNED_HERO_PAGE_TAGS);
const _: () = assert_sorted(PRUNED_PROFILE_PAGE_TAGS);

/// The backdrop of each hero page. Its photographs are 4K and would take 320 MiB, but the sheet
/// blurs them beyond a quarter of a 1080p screen. The drawings are shown as they are.
const HERO_BACKDROP_STYLE: &str = "panorama/styles/hero_loadout_background_images.vcss_c";
const BLURRED_BACKDROP_SIZE: [u32; 2] = [480, 270];
const SHARP_BACKDROP_SIZE: [u32; 2] = [1920, 1080];

fn is_extras_subtree(path: &str) -> bool {
    path.contains("/events/")
        || path.contains("/battlepass/")
        || path.contains("/battle_pass/")
        || path.contains("/compendium/")
        || path.contains("/arcana/")
        || path.contains("/ability_draft/")
        || path.contains("/versus/")
        || path.contains("battle_pass")
        || path.contains("battlepass")
        || path.contains("compendium")
        || path.contains("crownfall")
        || path.contains("diretide")
        || path.contains("frostivus")
        || path.contains("international_20")
        || path.contains("dashboard_page_event")
        || path.contains("dashboard_page_versus")
        || path.contains("hud_versus")
        // Unmounted Dashboard subtrees dropped by `gemdota2_ui/src/menu/dashboard.rs` (G34).
        || path == "panorama/layout/play.vxml_c"
        || path == "panorama/styles/play.vcss_c"
        || path.contains("/plus/")
        || path.contains("dota_plus")
        || path.contains("plus_menu")
        || path.contains("guild_status")
        || path.contains("coaching_menu")
        || path.contains("notifications_menu")
        || path.contains("recent_armory")
        || path.contains("shards_menu")
        || path.contains("friend_menu")
        || path.contains("custom_lobby")
}

fn static_root_mask(tag: &str) -> u8 {
    match tag {
        "DOTADashboard" => ROOT_DASHBOARD,
        "PopupSettingsReborn" => ROOT_SETTINGS,
        "DOTAHud" => ROOT_HUD,
        _ => ROOT_CORE,
    }
}

fn dynamic_path_mask(path: &str) -> u8 {
    if path.contains("dashboard_background") || path.contains("dashboard_tabs_heroes") {
        ROOT_DASHBOARD
    } else if path.contains("dota_hud_") || path == HERO_DEMO_HUD_LAYOUT_PATH {
        ROOT_HUD
    } else {
        ROOT_CORE
    }
}

fn dynamic_tag_mask(tag: &str) -> u8 {
    match tag {
        "DOTAHeroesPage"
        | "DOTAHeroPageNewV2"
        | "DOTAProfileBattleStatsPage"
        | "DOTAProfileHeroStatsPage"
        | "DOTAWatchDownloadsPage"
        | "DOTAWatchDownloadsElement"
        | "DOTAContextMenuDemoMode"
        | "DOTAAvatarImage"
        | "PopupLobbySettings"
        | "PopupLobbyPassword" => ROOT_DASHBOARD,
        "DOTATooltipAbility" | "DOTAAbilityDetails" => ROOT_HUD | ROOT_TOOLTIPS,
        "DOTALobbyBrowser"
        | "DOTACustomGamesLobbyListPage"
        | "DOTACustomLobbyList"
        | "DOTACustomLobbyListRow"
        | "DOTALobby"
        | "DOTALobbyPlayerRow"
        | "DOTAHeroGridNew"
        | "DOTAHeroInspect"
        | "DOTASimpleHeroDescription"
        | "DOTAHudHeroPickingPlayer"
        | "DOTAHeroPickingCaptainsModePicksBans"
        | "DOTAHeroPickingMinimap"
        | "DOTAHeroPickingTeamComposition" => ROOT_HERO_PICK,
        _ => ROOT_HUD,
    }
}

/// Boot layout/stylesheet asset IDs plus per-image asset IDs scheduled by [`PanoramaClosure`].
pub type ScheduledPanoramaIds = (
    Vec<gemdota2_assets::Id>,
    BTreeMap<String, Vec<gemdota2_assets::Id>>,
);

/// Complete, verified Panorama dependency closure cooked from `STATIC_ROOTS` +
/// `DYNAMIC_ROOT_PATHS` + `DYNAMIC_ROOT_TAGS`, with exact per-root reachability masks.
#[derive(Clone, Debug)]
pub struct PanoramaClosure {
    pub layouts: Vec<String>,
    pub manifest: Vec<NamedPath>,
    pub stylesheets: Vec<String>,
    /// Normalized compiled image path -> max XML SVG rasterization size (if any).
    pub images: BTreeMap<String, Option<[u32; 2]>>,
    /// Per-layout root reachability mask (`ROOT_DASHBOARD | ROOT_SETTINGS | ROOT_HUD | ROOT_CORE`).
    pub layout_roots: BTreeMap<String, u8>,
    /// Per-image root reachability mask (`ROOT_DASHBOARD | ROOT_SETTINGS | ROOT_HUD | ROOT_CORE`).
    pub image_roots: BTreeMap<String, u8>,
    /// What is only behind the page of one hero or of a few, to be loaded when that is opened.
    pub hero_backdrops: BTreeSet<String>,
    pub observed_tags: BTreeSet<String>,
    pub font_defines: BTreeMap<String, String>,
}

struct ParsedLayout {
    layout: Layout,
    images: Vec<heatel::panorama::ImageRef>,
}

impl PanoramaClosure {
    /// Walk every Panorama layout, stylesheet, compiled image table, XML image
    /// `src`, and child custom tag transitively across `overlay -> dota -> core`.
    pub fn walk(install: &Install) -> Result<Self> {
        let mut by_root: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut parsed: BTreeMap<String, ParsedLayout> = BTreeMap::new();

        for entry in install.all_entries() {
            if entry.ext() != "vxml_c" || !entry.dir().starts_with("panorama/layout") {
                continue;
            }
            let path = entry.path();
            let bytes = install.read(&path)?;
            let resource = Resource::parse(&bytes)?;
            let mut layout_budget = Budget::new(64 << 20);
            let layout = layout_from_resource(&resource, &mut layout_budget)?;
            let mut source_budget = Budget::new(64 << 20);
            let images = source_from_resource(&resource, SourceKind::Layout, &mut source_budget)
                .map(|src| src.images)
                .unwrap_or_default();
            if let Some(root) = &layout.root {
                by_root
                    .entry(root.kind.clone())
                    .or_default()
                    .push(path.clone());
            }
            parsed.insert(path, ParsedLayout { layout, images });
        }

        let mut alias_map: BTreeMap<&str, &str> = BTreeMap::new();
        for &(tag, path) in ALIAS_TAGS {
            alias_map.insert(tag, path);
        }

        let resolve_auto = |tag: &str| -> Option<String> {
            // Core generic containers (`Panel`, `TooltipContents`) appear as root
            // of many unrelated files; never auto-map them by root element.
            if matches!(tag, "Panel" | "TooltipContents") {
                return None;
            }
            let paths = by_root.get(tag)?;
            if paths.len() == 1 {
                return Some(paths[0].clone());
            }
            let mut preferred: Vec<&String> = paths
                .iter()
                .filter(|path| {
                    let file = path
                        .rsplit('/')
                        .next()
                        .unwrap_or_default()
                        .trim_end_matches(".vxml_c");
                    let key = file.replace('_', "");
                    key.eq_ignore_ascii_case(tag)
                        || key.eq_ignore_ascii_case(tag.strip_prefix("DOTA").unwrap_or(tag))
                })
                .collect();
            (preferred.len() == 1).then(|| preferred.pop().expect("single match").clone())
        };

        let classify_tag = |tag: &str| -> Option<Result<Option<String>>> {
            if let Some(&alias_path) = alias_map.get(tag) {
                return Some(Ok(Some(alias_path.to_owned())));
            }
            // Core Panorama engine tags never auto-resolve to arbitrary `.vxml_c` files
            // that happen to use a core tag (like `<Panel>` or `<Button>`) as their root.
            if CORE_TAGS.binary_search(&tag).is_ok() {
                return Some(Ok(None));
            }
            if let Some(path) = resolve_auto(tag) {
                return Some(Ok(Some(path)));
            }
            if NATIVE_TAGS.binary_search(&tag).is_ok() {
                return Some(Ok(None));
            }
            None
        };

        let mut layout_queue: Vec<(String, u8, String)> = Vec::new();
        let mut manifest_map: BTreeMap<String, String> = BTreeMap::new();

        for &root_tag in STATIC_ROOTS {
            let path = match classify_tag(root_tag) {
                Some(Ok(Some(path))) => path,
                _ => {
                    return Err(Error::MissingPanorama {
                        path: root_tag.to_owned(),
                        origin: "STATIC_ROOTS".into(),
                    });
                }
            };
            manifest_map.insert(root_tag.to_owned(), path.clone());
            layout_queue.push((path, static_root_mask(root_tag), "STATIC_ROOTS".into()));
        }

        for &(path, reason) in DYNAMIC_ROOT_PATHS {
            if !parsed.contains_key(path) {
                return Err(Error::MissingPanorama {
                    path: path.to_owned(),
                    origin: format!("DYNAMIC_ROOT_PATHS ({reason})"),
                });
            }
            layout_queue.push((
                path.to_owned(),
                dynamic_path_mask(path),
                format!("DYNAMIC_ROOT_PATHS ({reason})"),
            ));
        }

        // Stock Hero Demo addon HUD overlay (`dota_addons/hero_demo/`), included whenever
        // the Hero Demo loose addon directory is mounted on `install`.
        if install.contains(HERO_DEMO_HUD_LAYOUT_PATH) {
            if !parsed.contains_key(HERO_DEMO_HUD_LAYOUT_PATH) {
                let bytes = install.read(HERO_DEMO_HUD_LAYOUT_PATH)?;
                let resource = Resource::parse(&bytes)?;
                let mut layout_budget = Budget::new(64 << 20);
                let layout = layout_from_resource(&resource, &mut layout_budget)?;
                let mut source_budget = Budget::new(64 << 20);
                let images =
                    source_from_resource(&resource, SourceKind::Layout, &mut source_budget)
                        .map(|src| src.images)
                        .unwrap_or_default();
                parsed.insert(
                    HERO_DEMO_HUD_LAYOUT_PATH.to_owned(),
                    ParsedLayout { layout, images },
                );
            }
            layout_queue.push((
                HERO_DEMO_HUD_LAYOUT_PATH.to_owned(),
                dynamic_path_mask(HERO_DEMO_HUD_LAYOUT_PATH),
                "HERO_DEMO_HUD_LAYOUT_PATH (stock Hero Demo cheat panel)".into(),
            ));
        }

        for &(tag, reason) in DYNAMIC_ROOT_TAGS {
            let path = match classify_tag(tag) {
                Some(Ok(Some(path))) => path,
                _ => {
                    return Err(Error::MissingPanorama {
                        path: tag.to_owned(),
                        origin: format!("DYNAMIC_ROOT_TAGS ({reason})"),
                    });
                }
            };
            manifest_map.insert(tag.to_owned(), path.clone());
            layout_queue.push((
                path,
                dynamic_tag_mask(tag),
                format!("DYNAMIC_ROOT_TAGS ({reason})"),
            ));
        }

        let mut layout_roots: BTreeMap<String, u8> = BTreeMap::new();
        let mut style_queue: BTreeMap<String, (u8, String)> = BTreeMap::new();
        // Seed stock `pre_loading_screen.vcss_c` directly into `ROOT_BOOT` so only its own
        // backdrop/vignette textures land in the boot bucket without pulling `dotastyles.vcss_c`
        // images out of `menu` into `boot`.
        if install.contains("panorama/styles/pre_loading_screen.vcss_c") {
            style_queue.insert(
                "panorama/styles/pre_loading_screen.vcss_c".to_owned(),
                (ROOT_BOOT, "boot_loading.xml".to_owned()),
            );
        }
        let mut image_origins: BTreeMap<String, (u8, String)> = BTreeMap::new();
        let mut svg_sizes: BTreeMap<String, [u32; 2]> = BTreeMap::new();
        let mut hero_backdrops = BTreeSet::new();
        let mut observed_tags = BTreeSet::new();

        while let Some((path, mask, origin)) = layout_queue.pop() {
            let prev = layout_roots.get(&path).copied().unwrap_or(0);
            let merged = prev | mask;
            if merged == prev {
                continue;
            }
            let delta = merged & !prev;
            layout_roots.insert(path.clone(), merged);
            if layout_roots.len() > MAX_CLOSURE_LAYOUTS {
                return Err(Error::Limit("Panorama layout closure"));
            }
            let Some(entry) = parsed.get(&path) else {
                return Err(Error::MissingPanorama { path, origin });
            };
            if prev == 0
                && let Some(root) = &entry.layout.root
                && CORE_TAGS.binary_search(&root.kind.as_str()).is_err()
            {
                manifest_map
                    .entry(root.kind.clone())
                    .or_insert_with(|| path.clone());
            }
            for include in &entry.layout.styles {
                let st_path = normalize_stylesheet_path(&include.path);
                let style_delta = if is_extras_subtree(&st_path) || is_extras_subtree(&path) {
                    ROOT_EXTRAS
                } else {
                    delta
                };
                style_queue
                    .entry(st_path)
                    .and_modify(|(m, _)| *m |= style_delta)
                    .or_insert_with(|| (style_delta, path.clone()));
            }
            let img_delta = if is_extras_subtree(&path) {
                ROOT_EXTRAS
            } else {
                delta
            };
            for image in &entry.images {
                if let Some(norm) = normalize_image_path(&image.path) {
                    image_origins
                        .entry(norm.clone())
                        .and_modify(|(m, _)| *m |= img_delta)
                        .or_insert_with(|| (img_delta, path.clone()));
                    if prev == 0 && norm.ends_with(".vsvg_c") && image.width > 0 && image.height > 0
                    {
                        record_svg_size(
                            &mut svg_sizes,
                            &norm,
                            [u32::from(image.width), u32::from(image.height)],
                        );
                    }
                }
            }

            let mut panels: Vec<&Panel> = entry
                .layout
                .root
                .iter()
                .chain(entry.layout.snippets.iter().map(|s| &s.panel))
                .collect();
            while let Some(panel) = panels.pop() {
                if pruned_tags(&path)
                    .binary_search(&panel.kind.as_str())
                    .is_ok()
                {
                    continue;
                }
                if prev == 0 {
                    observed_tags.insert(panel.kind.clone());
                }
                if let Some(raw_src) = panel.attr("src")
                    && !raw_src.is_empty()
                    && !raw_src.contains('{')
                    && let Some(norm) = normalize_image_path(raw_src)
                {
                    image_origins
                        .entry(norm.clone())
                        .and_modify(|(m, _)| *m |= img_delta)
                        .or_insert_with(|| (img_delta, path.clone()));
                    if prev == 0
                        && norm.ends_with(".vsvg_c")
                        && let Some(dims) = parse_xml_svg_size(
                            panel.attr("texturewidth"),
                            panel.attr("textureheight"),
                        )
                    {
                        record_svg_size(&mut svg_sizes, &norm, dims);
                    }
                }
                match classify_tag(&panel.kind) {
                    Some(Ok(Some(child_layout))) => {
                        if prev == 0 {
                            manifest_map
                                .entry(panel.kind.clone())
                                .or_insert_with(|| child_layout.clone());
                        }
                        let child_delta =
                            if is_extras_subtree(&child_layout) || is_extras_subtree(&path) {
                                ROOT_EXTRAS
                            } else {
                                delta
                            };
                        if (layout_roots.get(&child_layout).copied().unwrap_or(0) & child_delta)
                            != child_delta
                        {
                            layout_queue.push((child_layout, child_delta, path.clone()));
                        }
                    }
                    Some(Ok(None)) => {}
                    Some(Err(err)) => return Err(err),
                    None => {
                        return Err(Error::UnclassifiedTag {
                            tag: panel.kind.clone(),
                            origin: path.clone(),
                        });
                    }
                }
                panels.extend(&panel.children);
            }
        }

        // Walk stylesheets transitively (`@import` + CSS image table + font @defines).
        let mut style_roots: BTreeMap<String, u8> = BTreeMap::new();
        let mut parsed_styles: BTreeMap<String, heatel::panorama::Stylesheet> = BTreeMap::new();
        let mut font_defines = BTreeMap::new();
        while let Some((st_path, (mask, origin))) = style_queue.pop_first() {
            let prev = style_roots.get(&st_path).copied().unwrap_or(0);
            let merged = prev | mask;
            if merged == prev {
                continue;
            }
            let delta = merged & !prev;
            style_roots.insert(st_path.clone(), merged);
            if style_roots.len() > MAX_CLOSURE_STYLESHEETS {
                return Err(Error::Limit("Panorama stylesheet closure"));
            }
            if !parsed_styles.contains_key(&st_path) {
                if !install.contains(&st_path) {
                    return Err(Error::MissingPanorama {
                        path: st_path,
                        origin,
                    });
                }
                let bytes = install.read(&st_path)?;
                let css = read_style(&bytes)?;
                for def in &css.defines {
                    if def.name.to_ascii_lowercase().contains("font") {
                        font_defines.insert(def.name.clone(), def.value.clone());
                    }
                }
                parsed_styles.insert(st_path.clone(), css);
            }
            let css = &parsed_styles[&st_path];
            let css_img_delta = if is_extras_subtree(&st_path) {
                ROOT_EXTRAS
            } else {
                delta
            };
            for imp in &css.imports {
                let target = normalize_stylesheet_path(imp);
                let imp_delta = if is_extras_subtree(&target) || is_extras_subtree(&st_path) {
                    ROOT_EXTRAS
                } else {
                    delta
                };
                if (style_roots.get(&target).copied().unwrap_or(0) & imp_delta) != imp_delta {
                    style_queue
                        .entry(target)
                        .and_modify(|(m, _)| *m |= imp_delta)
                        .or_insert_with(|| (imp_delta, st_path.clone()));
                }
            }
            for image in &css.images {
                if let Some(norm) = normalize_image_path(&image.path) {
                    // Preserve stylesheet reachability mask verbatim; never demote images
                    // referenced by active HUD/Dashboard/Core stylesheets into `ROOT_EXTRAS`.
                    image_origins
                        .entry(norm.clone())
                        .and_modify(|(m, _)| *m |= css_img_delta)
                        .or_insert_with(|| (css_img_delta, st_path.clone()));
                    if st_path == HERO_BACKDROP_STYLE {
                        let photograph = norm.ends_with("_jpg.vtex_c");
                        let size = if photograph {
                            BLURRED_BACKDROP_SIZE
                        } else {
                            SHARP_BACKDROP_SIZE
                        };
                        record_svg_size(&mut svg_sizes, &norm, size);
                        hero_backdrops.insert(norm.clone());
                    }
                    if prev == 0 && norm.ends_with(".vsvg_c") && image.width > 0 && image.height > 0
                    {
                        record_svg_size(
                            &mut svg_sizes,
                            &norm,
                            [u32::from(image.width), u32::from(image.height)],
                        );
                    }
                }
            }
        }

        // Include custom gemdota menu images and native world healthbar art, failing loudly on ANY missing image.
        for &path in CUSTOM_MENU_IMAGE_PATHS {
            image_origins
                .entry(path.to_owned())
                .and_modify(|(m, _)| *m |= ROOT_DASHBOARD)
                .or_insert_with(|| (ROOT_DASHBOARD, "CUSTOM_MENU_IMAGE_PATHS".into()));
        }
        for &(path, svg_dims) in WORLD_HEALTHBAR_IMAGE_PATHS {
            image_origins
                .entry(path.to_owned())
                .and_modify(|(m, _)| *m |= ROOT_HUD)
                .or_insert_with(|| (ROOT_HUD, "WORLD_HEALTHBAR_IMAGE_PATHS".into()));
            if let Some(dims) = svg_dims {
                record_svg_size(&mut svg_sizes, path, dims);
            }
        }
        for &path in HUD_BUFF_ICON_PATHS {
            image_origins
                .entry(path.to_owned())
                .and_modify(|(m, _)| *m |= ROOT_HUD)
                .or_insert_with(|| (ROOT_HUD, "HUD_BUFF_ICON_PATHS".into()));
        }

        let mut images = BTreeMap::new();
        let mut image_roots = BTreeMap::new();
        for (img_path, (mask, origin)) in image_origins {
            if !install.contains(&img_path) {
                return Err(Error::MissingPanorama {
                    path: img_path,
                    origin,
                });
            }
            let size = svg_sizes.get(&img_path).copied();
            images.insert(img_path.clone(), size);
            image_roots.insert(img_path, mask);
        }

        let manifest = manifest_map
            .into_iter()
            .map(|(name, path)| NamedPath { name, path })
            .collect();

        Ok(Self {
            layouts: layout_roots.keys().cloned().collect(),
            manifest,
            stylesheets: style_roots.keys().cloned().collect(),
            images,
            layout_roots,
            image_roots,
            hero_backdrops,
            observed_tags,
            font_defines,
        })
    }

    /// Schedule every layout, stylesheet, and image (with SVG target sizing) onto `plan`.
    pub fn schedule(&self, plan: &mut Plan) -> Result<()> {
        let _ = self.schedule_with_ids(plan)?;
        Ok(())
    }

    /// Schedule every layout, stylesheet, and image onto `plan`, returning `(boot_source_ids,
    /// image_ids_by_path)` so logical bucket partitioning assigns exact `Id`s with 0 orphans.
    pub fn schedule_with_ids(&self, plan: &mut Plan) -> Result<ScheduledPanoramaIds> {
        let mut boot_ids = Vec::with_capacity(self.layouts.len() + self.stylesheets.len());
        for path in &self.layouts {
            boot_ids.push(plan.source_panorama(path)?.id());
        }
        for path in &self.stylesheets {
            boot_ids.push(plan.source_panorama(path)?.id());
        }
        let mut image_ids = BTreeMap::new();
        for (path, &svg_size) in &self.images {
            let ids = plan.image_sized_ids(path, svg_size)?;
            image_ids.insert(path.clone(), ids);
        }
        Ok((boot_ids, image_ids))
    }
}

fn record_svg_size(map: &mut BTreeMap<String, [u32; 2]>, path: &str, dims: [u32; 2]) {
    let clamped = [dims[0].min(MAX_SVG_DIM), dims[1].min(MAX_SVG_DIM)];
    if clamped[0] == 0 || clamped[1] == 0 {
        return;
    }
    map.entry(path.to_owned())
        .and_modify(|cur| {
            cur[0] = cur[0].max(clamped[0]);
            cur[1] = cur[1].max(clamped[1]);
        })
        .or_insert(clamped);
}

fn parse_xml_svg_size(w: Option<&str>, h: Option<&str>) -> Option<[u32; 2]> {
    let parse_dim = |s: &str| {
        s.trim()
            .strip_suffix("px")
            .unwrap_or(s.trim())
            .parse::<u32>()
            .ok()
            .filter(|&v| v > 0 && v <= MAX_SVG_DIM)
    };
    match (w.and_then(parse_dim), h.and_then(parse_dim)) {
        (Some(w), Some(h)) => Some([w, h]),
        (Some(w), None) => Some([w, w]),
        (None, Some(h)) => Some([h, h]),
        (None, None) => None,
    }
}

fn normalize_stylesheet_path(uri: &str) -> String {
    let path = uri
        .trim()
        .strip_prefix("s2r://")
        .or_else(|| uri.trim().strip_prefix("file://"))
        .unwrap_or(uri.trim())
        .replacen("{styles}/", "panorama/styles/", 1)
        .replacen("{resources}/", "panorama/", 1)
        .replace('\\', "/")
        .to_ascii_lowercase();
    if let Some(base) = path.strip_suffix(".css") {
        format!("{base}.vcss_c")
    } else {
        compiled(&path)
    }
}

fn normalize_image_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with("panel://")
        || trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
    {
        return None;
    }
    let path = trimmed
        .strip_prefix("s2r://")
        .or_else(|| trimmed.strip_prefix("file://"))
        .unwrap_or(trimmed)
        .replacen("{images}/", "panorama/images/", 1)
        .replacen("{resources}/", "panorama/", 1)
        .replace('\\', "/")
        .to_ascii_lowercase();
    let stem = path.strip_suffix("_c").unwrap_or(&path);
    let converted = match stem.rsplit_once('.') {
        Some((base, ext @ ("png" | "psd" | "tga" | "jpg"))) => format!("{base}_{ext}.vtex"),
        _ => stem.to_owned(),
    };
    if converted.ends_with(".vtex") || converted.ends_with(".vsvg") || converted.ends_with(".vmat")
    {
        Some(format!("{converted}_c"))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn open_full_install() -> (PathBuf, Install) {
        let dota_dir = PathBuf::from(std::env::var_os("DOTA_DIR").expect("set DOTA_DIR"));
        let core_dir = dota_dir.parent().expect("dota parent").join("core");
        let install = Install::open(&dota_dir)
            .expect("open dota VPK")
            .with_core(&core_dir)
            .expect("open core VPK")
            .overlay("maps/dota.vpk")
            .expect("overlay dota map VPK");
        (dota_dir, install)
    }

    #[test]
    fn tag_tables_are_sorted_and_disjoint() {
        assert!(
            CORE_TAGS.windows(2).all(|w| w[0] < w[1]),
            "CORE_TAGS sorted"
        );
        assert!(
            NATIVE_TAGS.windows(2).all(|w| w[0] < w[1]),
            "NATIVE_TAGS sorted"
        );
        for &tag in CORE_TAGS {
            assert!(
                NATIVE_TAGS.binary_search(&tag).is_err(),
                "{tag} appears in both CORE_TAGS and NATIVE_TAGS"
            );
        }
    }

    #[test]
    fn no_layout_of_a_pack_names_a_sound_that_would_stay_silent() {
        let (_, install) = open_full_install();
        let closure = PanoramaClosure::walk(&install).expect("full Panorama closure");
        let mut named = gemdota2_audio::Bindings::default();
        for path in &closure.layouts {
            let bytes = install.read(path).expect("read a layout");
            let resource = Resource::parse(&bytes).expect("a compiled layout");
            let budget = &mut heatel::Budget::new(64 << 20);
            let layout = heatel::panorama::layout_from_resource(&resource, budget);
            named.layout(&layout.expect("parse a layout"));
        }
        // The interface raises what stylesheets name, and no action of a layout.
        let silent: Vec<&str> = named.subjects(gemdota2_audio::Trigger::Panorama).collect();
        assert_eq!(silent, Vec::<&str>::new());
        assert!(closure.layouts.len() > 200, "{}", closure.layouts.len());
    }

    #[test]
    fn a_pack_has_every_layout_and_sheet_whole_in_less_than_two_thirds_of_their_bytes() {
        use super::super::panorama::without_tool_data;
        let (_, install) = open_full_install();
        let closure = PanoramaClosure::walk(&install).expect("full Panorama closure");
        let [mut all_bytes, mut packed_bytes] = [0; 2];
        let mut packed = |path: &str| {
            let file = install.read(path).expect("read a Panorama file");
            let lean = without_tool_data(file.clone());
            all_bytes += file.len();
            packed_bytes += lean.len();
            [file, lean]
        };
        for path in &closure.layouts {
            let [file, lean] = packed(path).map(|bytes| heatel::panorama::read_layout(&bytes));
            assert!(
                file.expect("a layout") == lean.expect("a packed layout"),
                "{path}"
            );
        }
        for path in &closure.stylesheets {
            let [file, lean] = packed(path).map(|bytes| read_style(&bytes));
            let mut file = file.expect("a sheet");
            file.source_map.clear();
            assert!(file == lean.expect("a packed sheet"), "{path}");
        }
        assert!(
            packed_bytes * 3 < all_bytes * 2,
            "{packed_bytes} of {all_bytes}"
        );
    }

    #[test]
    fn closure_classifies_all_tags_has_zero_missing_and_sizes_courier_svgs() {
        let (_, install) = open_full_install();
        let closure = PanoramaClosure::walk(&install).expect("full Panorama closure");
        assert!(
            closure.layouts.len() >= 250,
            "expected full transitive closure (>=250 layouts), got {}",
            closure.layouts.len()
        );
        assert!(
            closure.stylesheets.len() >= 250,
            "expected full stylesheet closure, got {}",
            closure.stylesheets.len()
        );
        assert!(
            closure.images.len() >= 1400,
            "expected full image closure, got {}",
            closure.images.len()
        );
        // Core VPK layouts must be present without any manual EXTRA_LAYOUT_PATHS.
        for required in [
            "panorama/layout/tooltips/tooltip_base.vxml_c",
            "panorama/layout/tooltips/tooltip_text.vxml_c",
            "panorama/layout/hud/tooltip_unit_damage_armor.vxml_c",
            "panorama/layout/hud/context_menu_courier.vxml_c",
            "panorama/layout/hud/dota_hud_str_agi_int.vxml_c",
            "panorama/layout/hud/dota_hud_pregame.vxml_c",
            "panorama/layout/hud/dota_hud_herodisplay.vxml_c",
            "panorama/layout/hud/dota_hud_herodisplay_row.vxml_c",
            "panorama/layout/hud/dota_hud_multi_unit.vxml_c",
            "panorama/layout/popups/popup_settings_reborn.vxml_c",
        ] {
            assert!(
                closure.layouts.iter().any(|p| p == required),
                "missing expected closure layout {required}"
            );
        }
        // Courier 48px SVG icons must capture XML texturewidth/textureheight.
        for icon in [
            "panorama/images/control_icons/24px/couriers.vsvg_c",
            "panorama/images/control_icons/24px/speed_boost.vsvg_c",
            "panorama/images/control_icons/24px/armor.vsvg_c",
            "panorama/images/control_icons/24px/arrow_alt_right.vsvg_c",
            "panorama/images/hud/reborn/courier_spinner.vsvg_c",
        ] {
            assert_eq!(
                closure.images.get(icon).copied().flatten(),
                Some([48, 48]),
                "expected 48x48 SVG target size for {icon}"
            );
        }
    }

    #[test]
    fn every_declared_native_tag_exists_in_libclient_so() {
        let (dota_dir, _) = open_full_install();
        let libclient = dota_dir.join("bin/linuxsteamrt64/libclient.so");
        if !libclient.is_file() {
            return;
        }
        let bytes = std::fs::read(&libclient).expect("read libclient.so");
        let mut missing = Vec::new();
        for &tag in NATIVE_TAGS {
            let mut needle = Vec::with_capacity(tag.len() + 2);
            needle.push(0);
            needle.extend_from_slice(tag.as_bytes());
            needle.push(0);
            if !bytes.windows(needle.len()).any(|w| w == needle.as_slice()) {
                missing.push(tag);
            }
        }
        assert!(
            missing.is_empty(),
            "NATIVE_TAGS entries absent from 7029 libclient.so: {missing:?}"
        );
    }

    #[test]
    fn all_css_define_primary_font_families_resolve_to_cooked_fonts() {
        let (dota_dir, install) = open_full_install();
        let closure = PanoramaClosure::walk(&install).expect("closure");
        // Check every @define font family primary name against cooked font files
        // in dota/panorama/fonts (*.otf/*.ttf) + core vgui/fonts (*.ttf).
        let mut cooked_names = BTreeSet::new();
        for entry in std::fs::read_dir(dota_dir.join("panorama/fonts")).expect("read fonts dir") {
            let path = entry.expect("font dir entry").path();
            if matches!(
                path.extension().and_then(|e| e.to_str()),
                Some("otf" | "ttf")
            ) && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
            {
                let prefix = stem.split('-').next().unwrap_or(stem).to_ascii_lowercase();
                cooked_names.insert(prefix);
            }
        }
        if let Some(shared) = install.shared() {
            for entry in shared.entries() {
                if entry.dir() == "vgui/fonts" && entry.ext() == "ttf" {
                    let name = entry.name().to_ascii_lowercase();
                    cooked_names.insert(name.clone());
                    if name == "cour" {
                        cooked_names.insert("courier new".into());
                    }
                }
            }
        }
        let mut unresolved = Vec::new();
        for (define_name, value) in &closure.font_defines {
            if define_name.to_ascii_lowercase().contains("size") {
                continue;
            }
            let primary = value
                .split(',')
                .next()
                .unwrap_or("")
                .trim()
                .trim_matches(['\'', '"'])
                .to_ascii_lowercase();
            if primary.is_empty() {
                continue;
            }
            if !cooked_names.contains(&primary) {
                unresolved.push((define_name.clone(), primary));
            }
        }
        assert!(
            unresolved.is_empty(),
            "CSS @define primary font families unresolved in cooked fonts: {unresolved:?}"
        );
    }

    #[test]
    fn hud_only_cook_has_zero_missing_and_valid_manifest() {
        let dota_dir = PathBuf::from(std::env::var_os("DOTA_DIR").expect("set DOTA_DIR"));
        let mut opts = super::super::CookOptions::for_map(
            dota_dir,
            super::super::MapChoice::Dota,
            super::super::HeroSelection::List(Vec::new()),
        );
        opts.include_all_units = false;
        opts.include_world = false;
        opts.include_particles = false;
        opts.include_audio = false;
        let report = super::super::cook_pack(&opts).expect("cook HUD closure pack");
        assert!(
            report.cooked.missing.is_empty(),
            "HUD cook reported missing entries: {:?}",
            report.cooked.missing
        );
        assert!(
            report.boot_descriptor.hud_layout_manifest.len() >= 250,
            "expected full manifest, got {}",
            report.boot_descriptor.hud_layout_manifest.len()
        );
        assert!(
            report
                .boot_descriptor
                .fonts
                .iter()
                .any(|f| f.contains("radiancem-regular")),
            "RadianceM monospaceNumbersFont missing from cooked fonts"
        );
        // Verify courier .vsvg icon cooked at 48x48 display/extent.
        let pack =
            gemdota2_assets::Pack::open(&report.cooked.store.manifest, report.cooked.identity)
                .expect("open cooked HUD pack");
        let courier_link = gemdota2_assets::Link::<gemdota2_assets::Texture>::interface_texture(
            "panorama/images/control_icons/24px/couriers.vsvg_c",
        )
        .expect("courier icon link");
        let key = pack.key(courier_link).expect("courier icon key in pack");
        let mut assets = gemdota2_assets::Assets::new(&pack, gemdota2_assets::Epoch::new(1));
        let req = pack
            .request(key, assets.epoch())
            .expect("request courier icon");
        let comp = pack
            .decode(req, &report.cooked.store.bundles[req.ordinal()].bytes)
            .expect("decode courier icon");
        assets.publish(comp).expect("publish courier icon");
        let gemdota2_assets::AssetState::Ready(tex) = assets.get(key) else {
            panic!("courier icon not ready");
        };
        assert_eq!(tex.extent(), [48, 48]);
        assert_eq!(tex.display(), [48, 48]);
        let stored_bytes: usize = report.cooked.store.manifest.len()
            + report
                .cooked
                .store
                .bundles
                .iter()
                .map(|b| b.bytes.len())
                .sum::<usize>();
        tracing::info!(
            entries = report.total_entries,
            layouts = report.hud_layout_count,
            manifest = report.boot_descriptor.hud_layout_manifest.len(),
            fonts = report.font_count,
            buckets = report.bucket_count,
            stored_kib = stored_bytes / 1024,
            raw_kib = report.raw_bytes / 1024,
            "HUD closure pack cooked"
        );
    }

    #[test]
    fn hero_demo_hud_layout_cooks_cleanly() {
        let dota_dir = PathBuf::from(std::env::var_os("DOTA_DIR").expect("set DOTA_DIR"));
        let game_root = dota_dir.parent().expect("game root");
        let core_dir = game_root.join("core");
        let demo_root = game_root.join("dota_addons/hero_demo");
        let mut install = Install::open(&dota_dir)
            .expect("open dota")
            .with_core(&core_dir)
            .expect("open core");
        install
            .push_fallback_dir(&demo_root)
            .expect("mount hero_demo");
        let closure = PanoramaClosure::walk(&install).expect("walk closure with hero_demo");
        assert!(
            closure
                .layouts
                .iter()
                .any(|p| p == HERO_DEMO_HUD_LAYOUT_PATH),
            "expected hud_hero_demo in closure layouts"
        );
        assert!(
            closure
                .stylesheets
                .iter()
                .any(|p| p == "panorama/styles/hud_hero_demo.vcss_c"),
            "expected hud_hero_demo.vcss_c in closure stylesheets"
        );
        assert!(
            closure
                .manifest
                .iter()
                .any(|e| e.name == "DOTAUIHeroPicker"),
            "expected DOTAUIHeroPicker in closure manifest"
        );
        let addon_loc = std::fs::read(demo_root.join("resource/addon_english.txt"))
            .expect("read hero_demo addon_english.txt");
        let (cooked_bytes, entry_count) =
            crate::hud::cook_locale_table([addon_loc.as_slice()]).expect("cook addon locale");
        assert!(
            cooked_bytes.starts_with(gemdota2_wire::locale::COOKED_LOCALE_MAGIC)
                && entry_count >= 50,
            "expected valid GD2LOC cooked addon locale table, got entries={entry_count}"
        );
        let decoded = heatel::keyvalues::decode_text(&addon_loc).expect("decode addon_english.txt");
        let entries = heatel::keyvalues::ordered_localization_table(&decoded);
        for token in [
            "SpawnUnits_ButtonCategory",
            "EditUnits_ButtonCategory",
            "Global_ButtonCategory",
            "FreeSpells_Button",
            "LevelUpSelectedHeroes_Button",
            "MaxLevelUpSelectedHeroes_Button",
            "QuitDemo_Button",
        ] {
            let needle = token.to_ascii_lowercase();
            assert!(
                entries.iter().any(|(k, _)| k.eq_ignore_ascii_case(token))
                    && cooked_bytes
                        .windows(needle.len())
                        .any(|w| w == needle.as_bytes()),
                "expected hero_demo locale token {token:?} in cooked table"
            );
        }
    }
}
