//! A browser host for the isolated worklet acceptance probe.
#![cfg(target_arch = "wasm32")]
use gemdota2_audio::*;
use gemdota2_web::BrowserOutlet;
use std::sync::Arc;
use wasm_bindgen::prelude::*;

/// As far ahead of the page as the client settles its sound.
const LEAD: u64 = 3072;

#[wasm_bindgen]
pub struct Probe {
    supervisor: DeviceSupervisor,
    media: Media,
    engine: AudioEngine,
    frames: u32,
}

/// The host passes original installed bytes. No encoded audio is embedded.
#[wasm_bindgen]
pub fn start_probe(
    stack: &[u8],
    events: &[u8],
    music: &[u8],
    mix: &[u8],
    graph: &[u8],
) -> Result<Probe, JsError> {
    let mut cook = Cooker::default();
    for (key, bytes) in [("stack.vsndstck", stack), ("events.vsndevts", events)] {
        cook.load(&mut |_| Ok::<_, AudioError>(bytes.to_vec()), key)?;
    }
    let name = "valve_dota_001.music.killed";
    let routing = Routing::read(mix, Some(graph))?;
    let bank = Arc::new(Catalog::compile(&cook.graph, routing, [name])?);
    let event = bank
        .event(name)
        .ok_or_else(|| JsError::new("missing music"))?;
    let clip = bank
        .files(event)
        .next()
        .ok_or_else(|| JsError::new("missing track"))?;
    let mut media = Media::mobile();
    media.decode(clip, music)?;
    let mut engine = AudioEngine::new(
        bank.clone(),
        Epoch::default(),
        Perspective::Spectator,
        Seed {
            match_id: 0,
            perspective: 0,
        },
        Sample(0),
        AudioTime::default(),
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
    let mixer = Mixer::new(bank.routing().clone(), Epoch::default(), Sample(0));
    Ok(Probe {
        supervisor: DeviceSupervisor::new(mixer, 8192).map_err(JsError::new)?,
        media,
        engine,
        frames: 0,
    })
}
#[wasm_bindgen]
impl Probe {
    pub fn attach(&mut self, outlet: BrowserOutlet) -> Result<(), JsError> {
        let attached = self.supervisor.attach_outlet(Box::new(outlet));
        attached.map_err(JsError::new)
    }
    /// Go on with what plays, as the client does before a frame.
    pub fn forecast(&mut self) -> Result<(), JsError> {
        self.supervisor
            .forecast(&mut self.media)
            .map_err(|_| JsError::new("forecast failed"))
    }
    /// Settle the sound of a frame. Every one changes the volume, so nothing forecast is of use
    /// again, which is as much work as a frame can be.
    pub fn frame(&mut self) -> Result<(), JsError> {
        self.frames += 1;
        self.supervisor.set_gains(AudioGains {
            master: 1000 - self.frames % 2,
            ..AudioGains::UNITY
        });
        self.supervisor.listen();
        let until = Sample(self.supervisor.metrics().played.0 + LEAD).max(self.engine.sample());
        self.engine
            .advance(until, &self.media)
            .map_err(|_| JsError::new("advance failed"))?;
        loop {
            let commands = self.engine.commands();
            let work = self
                .supervisor
                .produce_streaming(&mut self.media, commands, until)
                .map_err(|_| JsError::new("stream preparation failed"))?;
            if work.frames == 0 {
                return self.forecast();
            }
            self.engine.drain_prefix(work.consumed);
        }
    }
    /// Frames for which the music had no page at hand.
    pub fn missed(&self) -> u32 {
        self.supervisor.mixer().meters().stream_starved as u32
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
    Ok(Clip::decode(vsnd)?.samples().len())
}
