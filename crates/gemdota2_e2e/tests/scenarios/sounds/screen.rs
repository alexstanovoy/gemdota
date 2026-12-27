//! A presenter on a headless GPU, in a local demo.
use super::{super::deterministic_capture, ear::FRAME_NANOS};
use dotaoss_proto::{HeroId, SlotId, UnitView};
use gemdota2_engine::api::{Action, Clock, Input};
use gemdota2_feed::Match;
use gemdota2_present::Presenter;
use gemdota2_render::{Batching, FaceOffset};
use gemdota2_testkit::Manual;

pub struct Screen {
    presenter: Presenter,
    clock: Clock<Manual>,
    target: wgpu::TextureView,
    _gpu: super::super::Permit,
}

impl Screen {
    const SIZE: [u32; 2] = [1280, 720];

    pub fn in_demo(hero: HeroId) -> Self {
        let native = deterministic_capture::native_harness();
        let pack = deterministic_capture::playable_showcase_pack_dir(native);
        let permit = super::super::gpu_permit();
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let [width, height] = Self::SIZE;
        let target = native.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("speaking face"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let mut clock = Clock::new(Manual::default());
        clock.port_mut().nanos = 1_000_000_000;
        let at = clock.now().expect("scenario clock");
        let mut presenter = Presenter::new(Match::network(), at, Self::SIZE);
        let mounted = native.mount_pack_cached(presenter.client_mut(), at, pack);
        mounted.expect("mount the playable pack");
        presenter.hydrate_pack(at);
        let device = native.render_device();
        presenter
            .attach_render_device(device, format, Self::SIZE, Batching::Indirect)
            .expect("attach a headless GPU");
        let launched = presenter.client_mut().launch_demo(at, hero);
        launched.expect("launch the demo");
        Self {
            presenter,
            clock,
            target: target.create_view(&wgpu::TextureViewDescriptor::default()),
            _gpu: permit,
        }
    }

    /// Present so many frames. Returns how many faces moved on each.
    pub fn faces(&mut self, frames: usize) -> Vec<usize> {
        let mut frame = || {
            self.clock.port_mut().nanos += FRAME_NANOS;
            let at = self.clock.now().expect("scenario clock");
            let shown = self.presenter.present(at, &self.target);
            shown.expect("present a frame");
            self.presenter.speaking()
        };
        (0..frames).map(|_| frame()).collect()
    }

    /// Put this in the place of every face that speaks from now on.
    pub fn mask(&mut self, face: Option<Vec<FaceOffset>>) {
        self.presenter.client_mut().mask_faces(face);
    }

    /// Have faces do nothing by themselves from now on.
    pub fn still_faces(&mut self) {
        self.presenter.client_mut().still_faces();
    }

    /// How many faces did not fit their models so far.
    pub fn refused(&self) -> u64 {
        self.presenter.faces_refused()
    }

    /// Give the player's hero an order that depends on where it is.
    pub fn order(&mut self, order: impl FnOnce(&UnitView) -> Action) {
        let at = self.clock.now().expect("scenario clock");
        let client = self.presenter.client_mut();
        let input = {
            let snap = client.match_snapshot(at);
            let frame = snap.frame.as_ref().expect("a match in view");
            let hero = frame.hero(SlotId::of::<0>()).expect("the player's hero");
            Input::Play(frame.presented(), order(hero.observation()))
        };
        client.input(at, input).expect("an order the client admits");
    }
}
