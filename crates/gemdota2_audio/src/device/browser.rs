//! Wasm-facing adapter for the producer worker. The application owns the
//! supervisor, media and committed commands in that worker.
use super::{DeviceReader, DeviceSupervisor};
use js_sys::Float32Array;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub struct BrowserDevice {
    reader: DeviceReader,
    samples: Box<[f32]>,
}
impl DeviceSupervisor {
    /// Connect at the actual AudioContext rate, including non-48 kHz devices.
    pub fn browser(&mut self, rate: u32) -> Result<BrowserDevice, &'static str> {
        Ok(BrowserDevice {
            reader: self.attach(rate, 2)?,
            samples: vec![0.; 1024].into_boxed_slice(),
        })
    }
}
#[wasm_bindgen]
impl BrowserDevice {
    /// render() receives one of the worklet's transferable stereo buffers.
    pub fn render(&mut self, dst: &Float32Array) -> Result<(), JsError> {
        let n = dst.length() as usize;
        if n > self.samples.len() || !n.is_multiple_of(2) {
            return Err(JsError::new("invalid stereo block size"));
        }
        let src = &mut self.samples[..n];
        self.reader.fill(src);
        dst.copy_from(src);
        Ok(())
    }
    pub fn close(&self) {
        self.reader
            .ring
            .active
            .store(false, std::sync::atomic::Ordering::Release);
    }
}
