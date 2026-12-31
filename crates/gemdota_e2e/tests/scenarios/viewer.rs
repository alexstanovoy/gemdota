//! Somebody who watches a recorded match on a screen, from one tick to another and back.
use super::effects::device::read;
use dotaoss_proto::{SlotId, Vec2};
use gemdota_draw::ParticleFrame;
use gemdota_engine::api::{Clock, Control, Input, Instant, Perspective, Tick, WorldFrame};
use gemdota_feed::Match;
use gemdota_present::{HostEvent, Modifiers, Presenter};
use gemdota_render::Batching;
use gemdota_testkit::{
    Manual,
    capture::{CaptureScene, FrameSpec, NativeHarness, world_actors::on_map},
};

pub(super) struct Viewer {
    pub presenter: Presenter,
    nanos: u64,
    screen: wgpu::Texture,
    view: wgpu::TextureView,
    /// What the camera looks at, in the coordinates of the map.
    looks_at: [i32; 2],
}

/// An effect that runs, and since which millisecond of the match.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Running {
    pub name: String,
    pub since: i64,
}

impl Viewer {
    const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
    const SCREEN: [u32; 2] = [640, 360];

    pub fn of(native: &NativeHarness, spec: &FrameSpec, looks_at: [i32; 2]) -> Self {
        Self::with_screen(native, spec, looks_at, Self::SCREEN)
    }

    pub fn with_screen(
        native: &NativeHarness,
        spec: &FrameSpec,
        looks_at: [i32; 2],
        size: [u32; 2],
    ) -> Self {
        let replay = spec.replay_bytes.clone().expect("a recorded match");
        let session = Match::recording(replay, at(0), Perspective::Spectator);
        let mut presenter = Presenter::new(session.expect("open it"), at(0), size);
        // The spell and combat reference films were captured from Dota 2's observer camera with
        // stock map atmospheric haze and combat numbers enabled (without seated-player HUD bars).
        presenter.client_mut().set_spectator_atmospheric_haze(true);
        presenter.client_mut().set_spectator_all_floaters(true);
        native
            .mount_pack_cached(presenter.client_mut(), at(0), &spec.pack_dir)
            .expect("mount the pack");
        let device = native.render_device();
        presenter
            .attach_render_device(device, Self::FORMAT, size, Batching::Indirect)
            .expect("attach the device");
        presenter.hydrate_pack(at(0));
        let [width, height] = size;
        let screen = native.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("screen"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: Self::FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        Self {
            presenter,
            nanos: 0,
            view: screen.create_view(&wgpu::TextureViewDescriptor::default()),
            screen,
            looks_at,
        }
    }

    /// Where among the [`pixels`](Self::pixels) of a screen no other size was asked for one is that is
    /// so far from the middle.
    pub fn byte_of([x, y]: [i32; 2]) -> usize {
        let [width, height] = Self::SCREEN.map(u32::cast_signed);
        ((height / 2 + y) * width + width / 2 + x).cast_unsigned() as usize * 4
    }

    /// What is on the screen, four bytes a pixel.
    pub fn pixels(&self, native: &NativeHarness) -> Vec<u8> {
        let (device, queue) = (native.device(), native.queue());
        let size = self.screen.size();
        let row = size.width * 4;
        let bytes = u64::from(row * size.height);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("what is on the screen"),
            size: bytes,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        let layout = wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(row),
            rows_per_image: Some(size.height),
        };
        let copy = wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout,
        };
        encoder.copy_texture_to_buffer(self.screen.as_image_copy(), copy, size);
        queue.submit([encoder.finish()]);
        read(device, queue, &buffer, bytes)
    }

    /// The effects that run and have `part` in the names of their systems.
    pub fn runs(&self, part: &str) -> Vec<Running> {
        let effects = self.presenter.client().live_effects();
        let named = effects.filter_map(|effect| {
            let name = effect.tree.definition.path.rsplit('/').next()?;
            let since = effect.start.at.micros() / 1000;
            name.contains(part).then(|| Running {
                name: name.to_owned(),
                since,
            })
        });
        named.collect()
    }

    pub fn hold_alt(&mut self) {
        let key = HostEvent::Key {
            code: "AltLeft",
            modifiers: Modifiers {
                alt: true,
                ..Modifiers::default()
            },
            down: true,
            repeat: false,
        };
        self.presenter
            .on_event(at(self.nanos), key)
            .expect("hold Alt");
    }

    pub fn seek(&mut self, tick: u32) {
        let seek = Input::Transport(Control::Seek(Tick::new(tick)));
        self.presenter.input(at(self.nanos), seek).expect("seek");
        self.look_at(self.looks_at);
    }

    pub fn look_at(&mut self, place: [i32; 2]) {
        self.looks_at = place;
        let [x, y] = on_map(place);
        self.presenter
            .focus_point(at(self.nanos), Vec2::from_ints(x, y));
    }

    /// Watches the hero of a seat, whose portrait the HUD shows from then on.
    pub fn watch(&mut self, seat: u8) {
        let seat = SlotId::new(seat);
        let watched = self.presenter.input(at(self.nanos), Input::Focus(seat));
        watched.expect("watch a player");
    }

    /// What plays on the portrait that the HUD shows.
    pub fn portrait(&mut self) -> ParticleFrame {
        let client = self.presenter.client_mut();
        let frame = client.prepare_frame(at(self.nanos)).expect("prepare");
        let panels = frame.expect("a match").draw.overlay.offscreen.scene_panels;
        let own = panels.into_iter().find(|panel| panel.actor_key.is_some());
        own.expect("the portrait of the HUD").effect
    }

    /// Plays on up to `tick`. The match goes on with nothing drawn while its window is `covered`.
    pub fn play_to(&mut self, tick: u32, covered: bool) {
        // Two frames for every tick, and as many more as it takes to begin.
        for _ in 0..1000 {
            self.nanos += 16_666_667;
            let now = at(self.nanos);
            if covered {
                let client = self.presenter.client_mut();
                client.advance_frame(now).expect("play on unseen");
            } else {
                self.presenter.present(now, &self.view).expect("present");
            }
            let frame = self.presenter.match_snapshot(now).frame;
            if frame.is_some_and(|frame| frame.header().tick >= tick) {
                return;
            }
        }
        panic!("tick {tick} is never played");
    }

    /// The match as it is on the screen.
    pub fn frame(&self) -> WorldFrame<'_> {
        let shown = self.presenter.match_snapshot(at(self.nanos));
        shown.frame.expect("a match that is played")
    }

    /// Plays on up to the very moment of `spec`, and has a `look` at every frame on the way.
    pub fn film_to(&mut self, spec: &FrameSpec, mut look: impl FnMut(&Presenter)) {
        const TICK: u64 = 1 << 16;
        const TICKS_A_SECOND: u64 = 30;
        let CaptureScene::Playback { frames_per_tick } = spec.scene else {
            panic!("a match that is played");
        };
        let moment = |tick: u32, part: u16| u64::from(tick) * TICK + u64::from(part);
        for _ in 0..10_000 {
            let shown = self.presenter.last_capture_meta();
            let shown = shown.map_or(0, |shown| moment(shown.tick, shown.fraction_q16));
            let left = moment(spec.tick, spec.fraction_q16).saturating_sub(shown);
            if left == 0 {
                return;
            }
            // As even as can be: some streaks are the longer the shorter a frame is.
            let frames = left.div_ceil(TICK / u64::from(frames_per_tick));
            let nanos = (left / frames).max(1) * 1_000_000_000;
            self.nanos += nanos.div_ceil(TICK * TICKS_A_SECOND);
            self.presenter
                .present(at(self.nanos), &self.view)
                .expect("present");
            look(&self.presenter);
        }
        panic!("tick {} is never played", spec.tick);
    }
}

fn at(nanos: u64) -> Instant {
    Clock::new(Manual { nanos }).now().expect("manual clock")
}
