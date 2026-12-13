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
    mod input;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod journey;
    mod keys;
    mod local_lobby;
    mod network;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod panorama_hud;
    mod playout;
    mod pointer;
    mod queue;
    mod replay;
    mod scene;
    mod shop;
    mod team;
    mod ui;
    mod world;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod world_parity;
}
