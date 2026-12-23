//! Somebody who watches a recorded match on a screen, from one tick to another and back.
use dotaoss_proto::Vec2;
use gemdota2_engine::api::{Clock, Control, Input, Instant, Perspective, Tick};
use gemdota2_feed::Match;
use gemdota2_present::{HostEvent, Modifiers, Presenter};
use gemdota2_render::Batching;
use gemdota2_testkit::{
    Manual,
    capture::{FrameSpec, NativeHarness, world_actors::on_map},
};

pub(super) struct Viewer {
    pub presenter: Presenter,
    nanos: u64,
    screen: wgpu::TextureView,
    /// What the camera looks at, in the coordinates of the map.
    looks_at: [i32; 2],
}

impl Viewer {
    const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
    const SCREEN: [u32; 2] = [640, 360];

    pub fn of(native: &NativeHarness, spec: &FrameSpec, looks_at: [i32; 2]) -> Self {
        let replay = spec.replay_bytes.clone().expect("a recorded match");
        let session = Match::recording(replay, at(0), Perspective::Spectator);
        let mut presenter = Presenter::new(session.expect("open it"), at(0), Self::SCREEN);
        native
            .mount_pack_cached(presenter.client_mut(), at(0), &spec.pack_dir)
            .expect("mount the pack");
        let device = native.render_device();
        presenter
            .attach_render_device(device, Self::FORMAT, Self::SCREEN, Batching::Indirect)
            .expect("attach the device");
        presenter.hydrate_pack(at(0));
        let [width, height] = Self::SCREEN;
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
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        Self {
            presenter,
            nanos: 0,
            screen: screen.create_view(&wgpu::TextureViewDescriptor::default()),
            looks_at,
        }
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
                self.presenter.present(now, &self.screen).expect("present");
            }
            let frame = self.presenter.match_snapshot(now).frame;
            if frame.is_some_and(|frame| frame.header().tick >= tick) {
                return;
            }
        }
        panic!("tick {tick} is never played");
    }
}

fn at(nanos: u64) -> Instant {
    Clock::new(Manual { nanos }).now().expect("manual clock")
}
