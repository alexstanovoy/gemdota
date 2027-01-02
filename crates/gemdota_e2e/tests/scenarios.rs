mod scenarios {
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod ability_and_fx;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod aims;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod airborne;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod ambient;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod ambient_residency;
    mod animation;
    #[cfg(feature = "cook")]
    mod appearance;
    mod assets;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod attack_projectiles;
    mod audio;
    mod audio_announcer;
    mod audio_casts;
    mod audio_draft;
    mod audio_effects;
    mod audio_last_words;
    mod audio_loops;
    mod audio_sessions;
    mod audio_stages;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod audio_streams;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod bodies;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod buildings;
    mod buyback;
    mod camera;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod casts;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod change;
    mod clock;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod combat;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod combat_feel;
    mod courier;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod creeps;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod deterministic_capture;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod device;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod duel;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod effect_texts;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod effects;
    mod feed;
    mod frame_determinism;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod fx_et_ring_smoke;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod fx_facts;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod fx_mechanisms;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod fx_rows;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod glyphs;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod gpu_scene;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod hero_page;
    mod hero_turn;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod heroes;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod hidden_and_forms;
    mod hosted_lobby;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod hotkeys;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod hud_choices;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod hud_demo;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod hud_facts;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod hud_gameplay;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod hud_hands;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod hud_heroes;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod hud_interactions;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod hud_match;
    #[cfg(feature = "cook")]
    mod hud_roster;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod hud_shop;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod hud_states;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod hud_watchers;
    mod input;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod inspection;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod item_effects;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod journey;
    mod keys;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod loader_barrier;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod lobbies;
    mod local_demo;
    mod local_lobby;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod looks;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod marks;
    mod match_hud;
    mod menu;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod menu_accounts;
    mod menu_coordinator;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod menu_hands;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod menu_ladder;
    mod menu_lifecycle;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod menu_pages;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod menu_queue;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod menu_screens;
    mod network;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod news;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod open_replay;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod order_marks;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod outcries;
    mod pack_cache;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod panorama_hud;
    #[cfg(feature = "cook")]
    mod picking;
    mod playout;
    mod pointer;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod portrait_fx;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod portraits_and_states;
    mod presentation_streams;
    mod queue;
    mod radovid_e2e;
    #[cfg(unix)]
    mod reconnect;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod recorded_match;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod rematches;
    mod replay;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod residency;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod roster_sweep;
    #[cfg(feature = "cook")]
    mod rts_playability;
    mod scene;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod screen;
    mod service_lobbies;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod settings;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod settings_frames;
    mod shop;
    mod sight;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod sounds;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod spells;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod squads;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod summons;
    mod team;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod transitions;
    mod ui;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod viewer;
    mod voices;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod wards_and_channelbar;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod windowed;
    mod world;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod world_actors;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod world_parity;

    pub(crate) fn load_keys(template: &str) -> gemdota_engine::api::Keys {
        let bytes = gemdota_testkit::Install::open()
            .read("cfg/dotakeys.lst")
            .expect("installed cfg/dotakeys.lst");
        let cooked = gemdota_cooker::cook_keymap(&bytes).expect("cook cfg/dotakeys.lst");
        gemdota_engine::api::Keys::from_keymap(&cooked, Some(template))
            .expect("select keymap template")
    }

    pub(crate) fn bind_hud(
        hud: &mut gemdota_engine::api::MatchHud,
        at: gemdota_engine::api::Instant,
        app: &gemdota_engine::api::ClientApp<gemdota_feed::Session>,
    ) -> Result<gemdota_ui::Work, gemdota_ui::Error> {
        let snap = app.snapshot(at);
        hud.bind(&snap, app.quotes_for(&snap))
    }

    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    struct Semaphore {
        state: std::sync::Mutex<usize>,
        cv: std::sync::Condvar,
    }

    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    impl Semaphore {
        const fn new(permits: usize) -> Self {
            Self {
                state: std::sync::Mutex::new(permits),
                cv: std::sync::Condvar::new(),
            }
        }

        fn acquire(
            &'static self,
            held: &'static std::thread::LocalKey<std::cell::Cell<bool>>,
        ) -> Permit {
            if held.get() {
                panic!(
                    "thread already holds a GPU permit; drop the previous Stage or Permit before acquiring another"
                );
            }
            let mut avail = self.state.lock().unwrap_or_else(|e| e.into_inner());
            while *avail == 0 {
                avail = self.cv.wait(avail).unwrap_or_else(|e| e.into_inner());
            }
            *avail -= 1;
            drop(avail);
            held.set(true);
            Permit {
                sem: self,
                held,
                _not_send: std::marker::PhantomData,
            }
        }
    }

    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    #[must_use]
    pub(crate) struct Permit {
        sem: &'static Semaphore,
        held: &'static std::thread::LocalKey<std::cell::Cell<bool>>,
        _not_send: std::marker::PhantomData<*const ()>,
    }

    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    impl Drop for Permit {
        fn drop(&mut self) {
            self.held.set(false);
            let mut avail = self.sem.state.lock().unwrap_or_else(|e| e.into_inner());
            *avail += 1;
            self.sem.cv.notify_one();
        }
    }

    /// Cap concurrent heavy Vulkan GPU E2E tests to 3 to keep peak VRAM and RSS bounded
    /// while pure-CPU scenarios run freely across all host cores: one that draws nothing takes no
    /// permit. The test kit bounds browsers itself; a test that needs both takes this one first.
    ///
    /// A thread may hold at most one permit at a time; acquiring another while still holding one
    /// panics immediately instead of self-deadlocking or AB-BA deadlocking across threads.
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    pub(crate) fn gpu_permit() -> Permit {
        static GPU_SEM: Semaphore = Semaphore::new(3);
        thread_local! {
            static GPU_HELD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        }
        GPU_SEM.acquire(&GPU_HELD)
    }

    pub(crate) fn remove_if_exists(path: &std::path::Path) {
        if let Err(err) = std::fs::remove_file(path)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            panic!("failed to remove {}: {err}", path.display());
        }
    }
}
