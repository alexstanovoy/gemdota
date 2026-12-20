mod scenarios {
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod ability_and_fx;
    mod animation;
    #[cfg(feature = "cook")]
    mod appearance;
    mod assets;
    mod audio;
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
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod glyphs;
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
    mod menu;
    mod network;
    mod pack_cache;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod panorama_hud;
    mod playout;
    mod pointer;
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
    mod team;
    mod ui;
    mod wave_a2;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod wave_a2_gpu;
    mod wave_a4;
    mod wave_b2;
    mod wave_b3;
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
