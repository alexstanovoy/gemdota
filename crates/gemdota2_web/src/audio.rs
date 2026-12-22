//! Wasm-facing output of the mixer. A page plays what it is given and tells how far it got.
use gemdota2_present::api::audio::{DeviceReader, DeviceSupervisor, SAMPLE_RATE};
use js_sys::Float32Array;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub struct BrowserDevice {
    reader: DeviceReader,
    samples: Vec<f32>,
}
impl BrowserDevice {
    /// The page has its AudioContext run at the rate of the mixer. The browser converts that for
    /// the hardware.
    pub fn attach(supervisor: &mut DeviceSupervisor) -> Result<BrowserDevice, &'static str> {
        Ok(BrowserDevice {
            reader: supervisor.attach(SAMPLE_RATE, 2)?,
            samples: Vec::new(),
        })
    }
}
#[wasm_bindgen]
impl BrowserDevice {
    /// The page has played `frames` since this was attached.
    pub fn reach(&mut self, frames: f64) {
        self.reader.reach(frames as u64);
    }
    /// Copy the stereo frames to play from there on. Returns how many they are.
    pub fn render(&mut self, dst: &Float32Array) -> usize {
        self.samples.resize(dst.length() as usize, 0.);
        let frames = self.reader.copy(&mut self.samples);
        let end = frames * 2;
        dst.subarray(0, end as u32).copy_from(&self.samples[..end]);
        frames
    }
    pub fn close(&self) {
        self.reader.close();
    }
}
