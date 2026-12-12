//! One complete bota frame per WebSocket message. The browser supplies stamps
//! in microseconds relative to performance.timeOrigin. No polling timer.
include!("../../../tools/product_guard.rs");

use gemdota2_engine::api::{HostTime, Input};
use gemdota2_feed::Wire;
use std::time::Duration;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::wasm_bindgen;

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub struct WebClient(Wire<HostTime>);

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
impl WebClient {
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(constructor))]
    pub fn new(name: String, micros: u64) -> Result<WebClient, String> {
        let mut wire = Wire::new(HostTime::measured(Duration::from_micros(micros)));
        wire.input(Input::Connect(name))
            .map_err(|e| format!("opening: {e:?}"))?;
        Ok(WebClient(wire))
    }

    pub fn incoming(&mut self, micros: u64, frame: &[u8]) -> Result<(), String> {
        *self.0.clock_mut() = HostTime::measured(Duration::from_micros(micros));
        self.0
            .frame(frame)
            .map_err(|e| format!("server frame: {e:?}"))
    }

    pub fn outgoing(&mut self) -> Result<Option<Vec<u8>>, String> {
        self.0
            .next_frame()
            .map_err(|e| format!("outgoing frame: {e:?}"))
    }

    pub fn phase(&self) -> String {
        format!("{:?}", self.0.app().phase())
    }
}

const _: () = assert!(
    !cfg!(gemdota_product) || (gemdota2_engine::api::PRODUCT_SAFE && gemdota2_render::PRODUCT_SAFE),
    "DotaOSS product cannot contain test features"
);

#[cfg(target_arch = "wasm32")]
mod audio;
#[cfg(target_arch = "wasm32")]
pub use audio::BrowserDevice;
