mod scenarios {
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod ability_and_fx;
    mod animation;
    #[cfg(feature = "cook")]
    mod appearance;
    mod assets;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod attack_projectiles;
    mod audio;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod buildings;
    mod buyback;
    mod camera;
    mod clock;
    mod courier;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod deterministic_capture;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod device;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod effects;
    mod feed;
    mod frame_determinism;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod glyphs;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod gpu_scene;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod hud_interactions;
    mod input;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod journey;
    mod keys;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod loader_barrier;
    mod local_demo;
    mod local_lobby;
    mod match_hud;
    mod menu;
    mod menu_lifecycle;
    mod network;
    mod pack_cache;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod panorama_hud;
    mod playout;
    mod pointer;
    mod presentation_streams;
    mod queue;
    mod replay;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod residency;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod roster_sweep;
    #[cfg(feature = "cook")]
    mod rts_playability;
    mod scene;
    mod shop;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod sounds;
    mod team;
    mod ui;
    mod voices;
    mod world;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod world_parity;

    pub(crate) fn load_keys(template: &str) -> gemdota2_engine::api::Keys {
        let bytes = gemdota2_testkit::Install::open()
            .read("cfg/dotakeys.lst")
            .expect("installed cfg/dotakeys.lst");
        let cooked = gemdota2_cooker::cook_keymap(&bytes).expect("cook cfg/dotakeys.lst");
        gemdota2_engine::api::Keys::from_keymap(&cooked, Some(template))
            .expect("select keymap template")
    }

    pub(crate) fn bind_hud(
        hud: &mut gemdota2_engine::api::MatchHud,
        at: gemdota2_engine::api::Instant,
        app: &gemdota2_engine::api::ClientApp<gemdota2_feed::Session>,
    ) -> Result<gemdota2_ui::Work, gemdota2_ui::Error> {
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

        fn acquire(&'static self) -> Permit {
            let mut avail = self.state.lock().unwrap_or_else(|e| e.into_inner());
            while *avail == 0 {
                avail = self.cv.wait(avail).unwrap_or_else(|e| e.into_inner());
            }
            *avail -= 1;
            Permit { sem: self }
        }
    }

    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    pub(crate) struct Permit {
        sem: &'static Semaphore,
    }

    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    impl Drop for Permit {
        fn drop(&mut self) {
            let mut avail = self.sem.state.lock().unwrap_or_else(|e| e.into_inner());
            *avail += 1;
            self.sem.cv.notify_one();
        }
    }

    /// Cap concurrent heavy Vulkan GPU E2E tests to 3 to keep peak VRAM and RSS bounded
    /// while pure-CPU scenarios run freely across all host cores.
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    pub(crate) fn gpu_permit() -> Permit {
        static GPU_SEM: Semaphore = Semaphore::new(3);
        GPU_SEM.acquire()
    }

    /// Cap concurrent live headless Chromium WebGPU browser processes to 2 across the
    /// entire test binary (1 permit per live browser instance; each owns an isolated temp
    /// profile dir and ephemeral localhost server).
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    pub(crate) fn web_permit() -> Permit {
        static WEB_SEM: Semaphore = Semaphore::new(2);
        WEB_SEM.acquire()
    }

    /// Acquire both a GPU permit and a Web browser permit in strict GPU -> Web order so
    /// mixed Native+Web tests account for both backends without deadlock risk.
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    pub(crate) fn gpu_and_web_permit() -> (Permit, Permit) {
        let gpu = gpu_permit();
        let web = web_permit();
        (gpu, web)
    }

    pub(crate) fn remove_if_exists(path: &std::path::Path) {
        if let Err(err) = std::fs::remove_file(path)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            panic!("failed to remove {}: {err}", path.display());
        }
    }

    pub(crate) fn remove_dir_if_exists(path: &std::path::Path) {
        if let Err(err) = std::fs::remove_dir_all(path)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            panic!("failed to remove dir {}: {err}", path.display());
        }
    }
}
