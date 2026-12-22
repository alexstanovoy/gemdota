//! Wasm-facing output of the mixer. The page is asked where it is right before the mixer goes on,
//! and is given the sound right after.
use gemdota2_present::api::audio::Outlet;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    /// What `audio/device.js` connects. It must not throw, for a frame is at work.
    pub type BrowserOutlet;
    #[wasm_bindgen(method)]
    fn played(this: &BrowserOutlet) -> Option<f64>;
    #[wasm_bindgen(method)]
    fn play(this: &BrowserOutlet, at: f64, stereo: &[f32]);
}

impl Outlet for BrowserOutlet {
    fn played(&mut self) -> Option<u64> {
        BrowserOutlet::played(self).map(|frames| frames as u64)
    }
    fn play(&mut self, at: u64, stereo: &[f32]) {
        BrowserOutlet::play(self, at as f64, stereo);
    }
}
