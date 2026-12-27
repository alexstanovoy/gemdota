//! Live Match interactive E2E proof over `Server::solo_cheats()` + `Presenter` on `Match::network()`:
//! - Reuses the shared warm Vulkan harness & pack fixture from `deterministic_capture`.
//! - Proves live TopBar (hidden transport, no HP/MP bars, ally UltReady diamond), Shop Search
//!   query filtering, RMB purchase deducting gold, live Chat typing, and local hero Death HUD +
//!   clickable `#BuybackButton` reviving the hero.
use super::{
    deterministic_capture::{capture_out_dir, fixture, native_harness},
    hud_demo::find_cell,
};
use dotaoss_proto::{AbilitySlot, Cheat, HeroId, ItemId, Role, SlotId, Target, Vec2};
use gemdota2_engine::api::{Action, AllyClick, Clock, Gesture, Input, Phase, Presented};
use gemdota2_feed::Match;
use gemdota2_present::{HostEvent, Modifiers, Presenter};
use gemdota2_render::Batching;
use gemdota2_testkit::{
    Expected, Manual, RawWire, Server,
    capture::{NativeHarness, cases, render_and_readback, save_png},
    expect,
};
use gemdota2_ui::{PanelId, Pointer, Ui};

pub(super) fn resolve_panel_center(ui: &Ui, path: &[&str]) -> [u32; 2] {
    let mut cur = ui.root();
    for &seg in path {
        cur = if let Some(kind) = seg.strip_prefix("@first:") {
            ui.descendants(cur)
                .expect("descendants")
                .iter()
                .find(|p| p.geometry.visible && p.kind == kind)
                .map(|p| p.id)
                .unwrap_or_else(|| panic!("no visible {kind} under {path:?}"))
        } else {
            ui.resolve(cur, seg)
                .unwrap_or_else(|e| panic!("resolve {path:?} at {seg}: {e}"))
        };
    }
    panel_center(ui, cur)
}

fn panel_center(ui: &Ui, panel: PanelId) -> [u32; 2] {
    let phys = ui
        .viewport()
        .physical(ui.panel(panel).expect("panel").geometry.bounds());
    [
        ((i64::from(phys[0].raw()) + i64::from(phys[2].raw()) / 2) / 64).max(0) as u32,
        ((i64::from(phys[1].raw()) + i64::from(phys[3].raw()) / 2) / 64).max(0) as u32,
    ]
}

fn send_outbound(client: &mut gemdota2_client::Client, link: &mut RawWire) {
    client.send_all(|m| link.send(m)).expect("flush outbox");
}

fn pump_until(
    client: &mut gemdota2_client::Client,
    link: &mut RawWire,
    clock: &mut Clock<Manual>,
    label: &'static str,
    mut pred: impl FnMut(&gemdota2_client::Client, &mut Clock<Manual>) -> bool,
) {
    send_outbound(client, link);
    for _ in 0..64 {
        if pred(client, clock) {
            return;
        }
        let Some(msg) = link.recv().expect("recv server msg") else {
            break;
        };
        clock.port_mut().nanos += 1_000_000;
        let at = clock.now().unwrap();
        client.on_server_msg(at, msg).expect("ingest server msg");
        send_outbound(client, link);
    }
    expect(pred(client, clock), Expected::contract(label, true));
}

struct LiveRig {
    native: &'static NativeHarness,
    _gpu: super::Permit,
    presenter: Presenter,
    link: RawWire,
    dire: gemdota2_client::Client,
    dire_link: RawWire,
    clock: Clock<Manual>,
}

const MOST_FRAMES_TO_SHOW: u32 = 64;

impl LiveRig {
    fn start(server: &Server) -> Self {
        let native = native_harness();
        let fx = fixture(native);
        let _gpu = super::gpu_permit();
        let viewport = cases::DEFAULT_VIEWPORT;
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let mut clock = Clock::new(Manual::default());
        let t0 = clock.now().unwrap();
        let mut presenter = Presenter::new(Match::network(), t0, viewport);
        native
            .mount_pack_cached(presenter.client_mut(), t0, &fx.pack_dir)
            .expect("mount pack");
        presenter
            .attach_render_device(native.render_device(), format, viewport, Batching::Indirect)
            .expect("attach headless GPU");
        let mut link = server.connect_wire();
        presenter
            .input(
                t0,
                Input::Connect {
                    name: "LiveRad".into(),
                    role: Role::Player,
                },
            )
            .expect("connect rad");
        pump_until(
            presenter.client_mut(),
            &mut link,
            &mut clock,
            "radiant entered lobby",
            |c, _| c.phase() == Phase::Lobby,
        );
        let mut dire_link = server.connect_wire();
        let mut dire = gemdota2_client::Client::new(Match::network(), t0, viewport);
        dire.input(
            t0,
            Input::Connect {
                name: "LiveDire".into(),
                role: Role::Player,
            },
        )
        .expect("connect dire");
        send_outbound(&mut dire, &mut dire_link);
        pump_until(
            presenter.client_mut(),
            &mut link,
            &mut clock,
            "radiant selecting",
            |c, _| c.phase() == Phase::Selecting,
        );
        pump_until(
            &mut dire,
            &mut dire_link,
            &mut clock,
            "dire selecting",
            |c, _| c.phase() == Phase::Selecting,
        );
        let at = clock.now().unwrap();
        presenter
            .input(at, Input::LockIn(HeroId::AXE))
            .expect("lock Axe");
        dire.input(at, Input::LockIn(HeroId::PUDGE))
            .expect("lock Pudge");
        send_outbound(presenter.client_mut(), &mut link);
        send_outbound(&mut dire, &mut dire_link);
        let ready = |c: &gemdota2_client::Client, clk: &mut Clock<Manual>| {
            c.phase() == Phase::Playing && c.match_snapshot(clk.now().unwrap()).frame.is_some()
        };
        pump_until(
            presenter.client_mut(),
            &mut link,
            &mut clock,
            "radiant playing",
            ready,
        );
        pump_until(&mut dire, &mut dire_link, &mut clock, "dire playing", ready);
        expect(
            presenter.phase(),
            Expected::contract("live Presenter reached Phase::Playing", Phase::Playing),
        );
        presenter.client_mut().hydrate_pack(clock.now().unwrap());
        let mut rig = Self {
            native,
            _gpu,
            presenter,
            link,
            dire,
            dire_link,
            clock,
        };
        // Nobody clicks at a match before it shows.
        for _ in 0..MOST_FRAMES_TO_SHOW {
            if !rig.presenter.client().holding_live_match_surface() {
                return rig;
            }
            rig.settle_render(16_000_000, None);
        }
        panic!("the match never shows");
    }

    fn step(&mut self, ticks: u32) {
        let tick_of = |c: &gemdota2_client::Client| c.session().app().latest_tick();
        for _ in 0..ticks {
            let rs = tick_of(self.presenter.client());
            let ds = tick_of(&self.dire);
            let at = self.clock.now().unwrap();
            self.presenter
                .input(at, Input::EndTurn)
                .expect("rad end turn");
            self.dire.input(at, Input::EndTurn).expect("dire end turn");
            send_outbound(self.presenter.client_mut(), &mut self.link);
            send_outbound(&mut self.dire, &mut self.dire_link);
            self.clock.port_mut().nanos += 33_333_333;
            pump_until(
                self.presenter.client_mut(),
                &mut self.link,
                &mut self.clock,
                "radiant advanced tick",
                |c, _| tick_of(c) != rs,
            );
            pump_until(
                &mut self.dire,
                &mut self.dire_link,
                &mut self.clock,
                "dire advanced tick",
                |c, _| tick_of(c) != ds,
            );
        }
        // Advance manual clock past the 1-tick playout anchor so match_snapshot() exposes the stepped tick.
        self.clock.port_mut().nanos += 35_000_000;
    }

    fn rad_presented(&mut self) -> Presented {
        let at = self.clock.now().unwrap();
        self.presenter
            .match_snapshot(at)
            .frame
            .as_ref()
            .expect("rad frame")
            .presented()
    }

    fn dire_presented(&mut self) -> Presented {
        let at = self.clock.now().unwrap();
        self.dire
            .match_snapshot(at)
            .frame
            .as_ref()
            .expect("dire frame")
            .presented()
    }

    fn rad_player(&mut self) -> Option<dotaoss_proto::PlayerView> {
        let at = self.clock.now().unwrap();
        self.presenter
            .match_snapshot(at)
            .frame
            .as_ref()?
            .players()
            .iter()
            .find(|p| p.slot == SlotId::of::<0>())
            .cloned()
    }

    fn click(&mut self, px: [u32; 2]) {
        self.clock.port_mut().nanos += 1_000_000;
        let t = self.clock.now().unwrap();
        self.presenter
            .on_pointer(t, Pointer::Mouse, Gesture::Down, px, false)
            .expect("down");
        self.presenter
            .on_pointer(t, Pointer::Mouse, Gesture::Up, px, false)
            .expect("up");
    }

    fn move_mouse(&mut self, px: [u32; 2]) {
        self.clock.port_mut().nanos += 1_000_000;
        let t = self.clock.now().unwrap();
        self.presenter
            .on_pointer(t, Pointer::Mouse, Gesture::Move, px, false)
            .expect("move");
    }

    fn type_keys(&mut self, codes: &[&'static str]) {
        for &code in codes {
            self.clock.port_mut().nanos += 1_000_000;
            let t = self.clock.now().unwrap();
            self.presenter
                .on_event(
                    t,
                    HostEvent::Key {
                        code,
                        modifiers: Modifiers::default(),
                        down: true,
                        repeat: false,
                    },
                )
                .expect("key");
        }
    }

    fn settle_render(&mut self, advance_ns: u64, save_tag: Option<&str>) {
        let viewport = cases::DEFAULT_VIEWPORT;
        self.clock.port_mut().nanos += advance_ns;
        let rgba = render_and_readback(
            self.native.device(),
            self.native.queue(),
            &mut self.presenter,
            self.clock.now().unwrap(),
            viewport,
            wgpu::TextureFormat::Rgba8UnormSrgb,
        )
        .unwrap_or_else(|e| panic!("render {save_tag:?}: {e}"));
        if let (Some(tag), Some(dir)) = (save_tag, capture_out_dir()) {
            save_png(
                &dir.join("single").join(format!("{tag}.png")),
                viewport[0],
                viewport[1],
                &rgba,
            )
            .expect("save live png");
        }
    }
}

/// In a match the left button spends nothing, however often it clicks, and the right one pays once.
#[test]
fn live_match_left_click_in_the_shop_costs_nothing_and_right_click_pays() {
    let server = Server::solo_cheats();
    let mut rig = LiveRig::start(&server);
    let (at, stamp) = (rig.clock.now().unwrap(), rig.rad_presented());
    let rich = Input::Play(
        stamp,
        Action::Setup(Cheat::Gold {
            amount: dotaoss_proto::CheatGold::of::<3000>(),
        }),
    );
    rig.presenter.input(at, rich).expect("gold");
    rig.step(4);
    let button = ["quickbuy", "ShopButton"];
    let button = resolve_panel_center(rig.presenter.active_ui().unwrap(), &button);
    rig.click(button);
    rig.settle_render(250_000_000, None);
    let hud = rig.presenter.client().match_hud().unwrap().hud();
    let axe = ItemId::from_key("item_ogre_axe").unwrap();
    let offered = find_cell(hud, "item_ogre_axe", None).expect("the shop sells an Ogre Axe");
    let offered = panel_center(&hud.ui, offered);
    // The item that the tree is of, while there is one.
    let tree_of = |rig: &LiveRig| {
        let hud = rig.presenter.client().match_hud().unwrap().hud();
        let chosen = hud.ui.resolve(hud.ui.root(), "CombineSelected").unwrap();
        let is_shown = hud.ui.panel(chosen).unwrap().geometry.visible;
        let shown = hud.shop_item_at_panel(chosen).filter(|_| is_shown);
        shown.map(|shown| shown.get() - 1)
    };
    let bag = |rig: &mut LiveRig| -> Vec<ItemId> {
        let match_now = rig.presenter.match_snapshot(rig.clock.now().unwrap());
        let frame = match_now.frame.as_ref().unwrap();
        let unit = frame.hero(SlotId::of::<0>()).unwrap().observation();
        unit.items.iter().flatten().map(|held| held.id).collect()
    };
    let gold = |rig: &mut LiveRig| rig.rad_player().and_then(|player| player.gold()).unwrap();
    let before = gold(&mut rig);
    for _ in 0..3 {
        rig.click(offered);
        rig.step(3);
    }
    rig.settle_render(250_000_000, Some("hud_live_shop_left_click"));
    let clicked = (gold(&mut rig) >= before, tree_of(&rig), bag(&mut rig));
    let rich = gold(&mut rig);
    let t = rig.clock.now().unwrap();
    rig.presenter
        .on_pointer(
            t,
            Pointer::Mouse,
            Gesture::Context(AllyClick::Follow),
            offered,
            false,
        )
        .expect("the right button");
    rig.step(5);
    rig.settle_render(100_000_000, None);
    expect(
        (clicked, gold(&mut rig) < rich, tree_of(&rig), bag(&mut rig)),
        Expected::contract(
            "three left clicks cost nothing and show the tree of the Ogre Axe; a right one pays for \
             it, closes the tree and brings the axe",
            (
                (true, Some(u32::from(axe.0)), Vec::new()),
                true,
                None,
                vec![axe],
            ),
        ),
    );
}

#[test]
fn live_match_shop_search_rmb_purchase_chat_and_death_buyback() {
    let server = Server::solo_cheats();
    let mut rig = LiveRig::start(&server);

    // Level Axe to 10, grant gold, and learn Culling Blade while at fountain shop.
    let at = rig.clock.now().unwrap();
    let stamp = rig.rad_presented();
    for cheat in [
        Cheat::Levels { count: 9 },
        Cheat::Gold {
            amount: dotaoss_proto::CheatGold::of::<2500>(),
        },
    ] {
        rig.presenter
            .input(at, Input::Play(stamp, Action::Setup(cheat)))
            .expect("cheat");
    }
    rig.step(4);
    let (at, stamp) = (rig.clock.now().unwrap(), rig.rad_presented());
    rig.presenter
        .input(
            at,
            Input::Play(stamp, Action::Learn(AbilitySlot::of::<3>())),
        )
        .expect("learn ult");
    rig.step(4);

    // 1. Live Seated Player TopBar: Transport hidden, NO TopBar HP/MP bars, ally UltReady diamond visible.
    rig.settle_render(0, Some("hud_live_player_topbar"));
    {
        let ui = rig.presenter.active_ui().expect("hud ui");
        let transport_vis = ui
            .resolve(ui.root(), "spectator_options")
            .ok()
            .and_then(|id| ui.panel(id).ok())
            .is_some_and(|p| p.geometry.visible && !p.classes.iter().any(|c| c == "Hidden"));
        let rad0 = ui
            .resolve(ui.root(), "RadiantPlayer0")
            .expect("RadiantPlayer0");
        let hb_op = ui
            .panel(ui.resolve(rad0, "HealthBar").expect("hb"))
            .expect("hb")
            .style
            .opacity;
        let mb_op = ui
            .panel(ui.resolve(rad0, "ManaBar").expect("mb"))
            .expect("mb")
            .style
            .opacity;
        let ult = ui
            .panel(ui.resolve(rad0, "TopBarUltIndicator").expect("ult"))
            .expect("ult");
        expect(
            transport_vis,
            Expected::contract("transport bar hidden for live seated player", false),
        );
        expect(
            (hb_op, mb_op),
            Expected::contract(
                "live player TopBar hides HP/MP bars without Alt held",
                (gemdota2_ui::Ratio::ZERO, gemdota2_ui::Ratio::ZERO),
            ),
        );
        expect(
            ult.classes.iter().any(|c| c == "UltReady")
                && ult.style.opacity == gemdota2_ui::Ratio::ONE,
            Expected::contract("allied live TopBar displays ready UltReady diamond", true),
        );
    }

    // 2. Live Shop Search query filtering: open shop, click SearchTextEntry, type "wand".
    let shop_btn = resolve_panel_center(
        rig.presenter.active_ui().expect("ui"),
        &["quickbuy", "ShopButton"],
    );
    rig.click(shop_btn);
    rig.settle_render(250_000_000, None);
    let search_px = resolve_panel_center(
        rig.presenter.active_ui().expect("ui"),
        &["shop", "SearchTextEntry"],
    );
    rig.click(search_px);
    rig.type_keys(&["KeyW", "KeyA", "KeyN", "KeyD"]);
    rig.settle_render(100_000_000, Some("hud_live_shop_search_filter"));
    {
        let ui = rig.presenter.active_ui().expect("ui");
        let cb = ui.resolve(ui.root(), "center_block").expect("cb");
        expect(
            ui.panel(cb).expect("cb").geometry.rect.size[0].raw() < 1200 * 64,
            Expected::contract("center_block remains compact with live hotkeys bound", true),
        );
        let results = ui
            .resolve(ui.root(), "SearchResults")
            .expect("SearchResults");
        expect(
            ui.panel(results).expect("results").geometry.visible,
            Expected::contract("Shop SearchResults opens while typing query", true),
        );
        let has_wand = ui.descendants(results).expect("desc").iter().any(|p| {
            p.geometry.visible
                && p.text
                    .as_deref()
                    .is_some_and(|s| s.to_ascii_lowercase().contains("magic wand"))
        });
        expect(
            has_wand,
            Expected::contract(
                "Shop SearchResults matches Magic Wand for query 'wand'",
                true,
            ),
        );
    }

    // 3. Live Shop RMB purchase: dismiss search, reopen Basics, RMB buy first item, verify gold deducted.
    let gold_before = rig.rad_player().and_then(|p| p.gold()).unwrap_or(0);
    rig.type_keys(&["Escape"]);
    rig.settle_render(100_000_000, None);
    rig.click(shop_btn);
    rig.settle_render(250_000_000, None);
    let first_basic = resolve_panel_center(
        rig.presenter.active_ui().expect("ui"),
        &["shop", "GridBasicItemsCategory", "@first:DOTAShopItem"],
    );
    rig.move_mouse(first_basic);
    let t = rig.clock.now().unwrap();
    rig.presenter
        .on_pointer(
            t,
            Pointer::Mouse,
            Gesture::Context(AllyClick::Follow),
            first_basic,
            false,
        )
        .expect("rmb purchase");
    rig.step(5);
    expect(
        rig.rad_player().and_then(|p| p.gold()).unwrap_or(0) < gold_before,
        Expected::contract("RMB shop purchase deducts local player gold", true),
    );
    rig.click(shop_btn);
    rig.move_mouse([640, 200]);
    rig.settle_render(250_000_000, None);

    // 4. Live in-game Chat typing: Enter -> "push mid" -> verify draft -> submit.
    rig.type_keys(&[
        "Enter", "KeyP", "KeyU", "KeyS", "KeyH", "Space", "KeyM", "KeyI", "KeyD",
    ]);
    rig.settle_render(250_000_000, Some("hud_live_chat_typing"));
    let draft_vis = rig
        .presenter
        .active_ui()
        .expect("ui")
        .panels()
        .iter()
        .any(|p| p.geometry.visible && p.text.as_deref().is_some_and(|s| s.contains("push mid")));
    expect(
        draft_vis,
        Expected::contract("live chat input displays active draft 'push mid'", true),
    );
    rig.type_keys(&["Enter"]);
    rig.step(4);

    // 5. Live local hero death & buyback: Dire Pudge kills Radiant Axe -> verify Death HUD -> click Buyback.
    let mid = cases::MID_CENTER;
    let (at, ds, rs) = (
        rig.clock.now().unwrap(),
        rig.dire_presented(),
        rig.rad_presented(),
    );
    rig.dire
        .input(
            at,
            Input::Play(ds, Action::Setup(Cheat::Levels { count: 15 })),
        )
        .expect("dire lvl");
    if let Some(rapier) = ItemId::from_key("item_rapier") {
        for _ in 0..3 {
            rig.dire
                .input(
                    at,
                    Input::Play(ds, Action::Setup(Cheat::Item { item: rapier })),
                )
                .expect("rapier");
        }
    }
    rig.dire
        .input(
            at,
            Input::Play(
                ds,
                Action::Setup(Cheat::Teleport {
                    at: Vec2::from_ints(mid, mid),
                }),
            ),
        )
        .expect("dire tp");
    rig.presenter
        .input(
            at,
            Input::Play(
                rs,
                Action::Setup(Cheat::Teleport {
                    at: Vec2::from_ints(mid + 60, mid + 60),
                }),
            ),
        )
        .expect("axe tp");
    rig.step(6);
    let at = rig.clock.now().unwrap();
    if let Some((ds, axe_id)) = rig.dire.match_snapshot(at).frame.as_ref().and_then(|f| {
        Some((
            f.presented(),
            f.hero(SlotId::of::<0>()).map(|h| h.observation().id)?,
        ))
    }) {
        rig.dire
            .input(at, Input::Play(ds, Action::Attack(Target::Unit(axe_id))))
            .expect("attack axe");
    }
    for _ in 0..90 {
        rig.step(1);
        if rig.rad_player().is_some_and(|p| !p.respawn_left.is_zero()) {
            break;
        }
    }
    rig.move_mouse([640, 200]);
    rig.settle_render(0, None);
    rig.settle_render(250_000_000, Some("hud_live_local_hero_death_buyback"));
    {
        let ui = rig.presenter.active_ui().expect("ui");
        let dp = ui
            .panel(ui.resolve(ui.root(), "death_panel_buyback").expect("dp"))
            .expect("dp");
        let bb = ui
            .panel(ui.resolve(dp.id, "BuybackButton").expect("bb"))
            .expect("bb");
        let rad0 = ui
            .panel(ui.resolve(ui.root(), "RadiantPlayer0").expect("rad0"))
            .expect("rad0");
        expect(
            dp.geometry.visible && dp.classes.iter().any(|c| c == "Dead"),
            Expected::contract("local hero death opens .Dead #death_panel_buyback", true),
        );
        expect(
            bb.geometry.visible
                && bb.action.is_some()
                && !dp.classes.iter().any(|c| c == "BuybackDisabled"),
            Expected::contract(
                "local hero death exposes enabled clickable #BuybackButton",
                true,
            ),
        );
        expect(
            rad0.classes.iter().any(|c| c == "Dead"),
            Expected::contract("TopBar RadiantPlayer0 reflects .Dead status", true),
        );
    }
    let bb_px = resolve_panel_center(
        rig.presenter.active_ui().expect("ui"),
        &["death_panel_buyback", "BuybackButton"],
    );
    rig.click(bb_px);
    rig.step(6);
    expect(
        rig.rad_player().is_some_and(|p| p.respawn_left.is_zero()),
        Expected::contract("clicking #BuybackButton revives local dead hero", true),
    );

    let at = rig.clock.now().unwrap();
    rig.presenter.input(at, Input::Leave).expect("leave");
    send_outbound(rig.presenter.client_mut(), &mut rig.link);
    rig.dire.input(at, Input::EndTurn).expect("dire final turn");
    send_outbound(&mut rig.dire, &mut rig.dire_link);
}
