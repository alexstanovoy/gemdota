//! A browser host for the isolated worklet acceptance probe.
#![cfg(target_arch = "wasm32")]
use gemdota2_audio::*;
use gemdota2_web::BrowserDevice;
use js_sys::Float32Array;
use std::sync::Arc;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub struct Probe {
    output: BrowserDevice,
    supervisor: DeviceSupervisor,
    media: Media,
    commands: Vec<Command>,
    used: usize,
}

/// The host passes original installed bytes. No encoded audio is embedded.
#[wasm_bindgen]
pub fn start_probe(
    rate: u32,
    stack: &[u8],
    events: &[u8],
    music: &[u8],
    mix: &[u8],
    graph: &[u8],
) -> Result<Probe, JsError> {
    let mut cook = Cooker::default();
    for (key, bytes) in [("stack.vsndstck", stack), ("events.vsndevts", events)] {
        cook.load(&mut |_| Ok(bytes.to_vec()), key)
            .map_err(|e| JsError::new(&e))?;
    }
    let name = "valve_dota_001.music.killed";
    let routing = Routing::read(mix, Some(graph)).map_err(|e| JsError::new(&e))?;
    let bank =
        Arc::new(Catalog::compile(&cook.graph, routing, [name]).map_err(|e| JsError::new(&e))?);
    let event = bank
        .event(name)
        .ok_or_else(|| JsError::new("missing music"))?;
    let clip = bank
        .files(event)
        .next()
        .ok_or_else(|| JsError::new("missing track"))?;
    let mut media = Media::mobile();
    media.decode(clip, music).map_err(|e| JsError::new(&e))?;
    let mut engine = AudioEngine::new(
        bank.clone(),
        Epoch::default(),
        Perspective::Spectator,
        Seed {
            match_id: 0,
            perspective: 0,
        },
        Sample(0),
        GameTime::default(),
    );
    engine
        .submit(Cue {
            event,
            request: Request {
                epoch: Epoch::default(),
                key: Key::default(),
                at: Time::Ui(Sample(0)),
                audience: Audience::Public,
                source: Some(Source::Listener),
            },
        })
        .map_err(|_| JsError::new("cue rejected"))?;
    engine
        .advance(Sample(48_000 * 30), &media)
        .map_err(|_| JsError::new("advance failed"))?;
    let mixer = Mixer::new(bank.routing().clone(), Epoch::default(), Sample(0));
    let mut supervisor = DeviceSupervisor::new(mixer, 2048).map_err(JsError::new)?;
    let output = BrowserDevice::attach(&mut supervisor, rate).map_err(JsError::new)?;
    Ok(Probe {
        output,
        supervisor,
        media,
        commands: engine.drain().collect(),
        used: 0,
    })
}
#[wasm_bindgen]
impl Probe {
    pub fn render(&mut self, dst: &Float32Array) -> Result<(), JsError> {
        for _ in 0..4 {
            let until = Sample(self.supervisor.mixer().next_sample().0 + 512);
            let work = self
                .supervisor
                .produce_streaming(&mut self.media, &self.commands[self.used..], until)
                .map_err(|_| JsError::new("stream preparation failed"))?;
            self.used += work.consumed;
            if work.frames < 512 {
                break;
            }
        }
        self.output.render(dst)
    }
    pub fn skipped(&self) -> u32 {
        (self.supervisor.metrics().starved + self.supervisor.mixer().meters().stream_starved) as u32
    }
    pub fn pcm(&self) -> usize {
        self.media.pcm_bytes()
    }
    pub fn encoded(&self) -> usize {
        self.media.encoded_bytes()
    }
}

#[wasm_bindgen]
pub fn decode_line(vsnd: &[u8]) -> Result<usize, JsError> {
    Clip::decode(vsnd)
        .map(|c| c.samples().len())
        .map_err(|e| JsError::new(&e))
}
