mod scenarios {
    mod animation;
    #[cfg(feature = "cook")]
    mod appearance;
    mod assets;
    mod audio;
    mod clock;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod device;
    mod feed;
    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    mod glyphs;
    mod input;
    mod local_lobby;
    mod network;
    mod playout;
    mod queue;
    mod scene;
    mod ui;
    mod world;
}
