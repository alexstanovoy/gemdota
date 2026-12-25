use crate::{
    gpu,
    render::{UNIT, camera},
};

use gemdota2_render::*;

const LIP: [i32; 3] = [0, -UNIT / 4, UNIT / 8];

/// A square with two corners a face can move, one of them by the second offset.
fn square() -> [Vertex; 4] {
    let corner = |x: i32, y: i32, face| Vertex {
        position: [x * UNIT, y * UNIT, 0],
        normal: [0., 0., 1.],
        tangent: [1., 0., 0., 1.],
        uv: [0.5; 2],
        joints: [0; 8],
        weights: [4096; 8],
        blend: [1., 0., 0., 0.],
        softness: [0.5; 4],
        paint: [1.; 4],
        face,
    };
    [
        corner(-1, -1, 0),
        corner(1, -1, 1),
        corner(1, 1, 0),
        corner(-1, 1, 2),
    ]
}

fn part(vertices: &[Vertex]) -> Part<'_> {
    Part {
        vertices,
        indices: &[0, 1, 2, 0, 2, 3],
        material: MaterialId::new(0),
        near: 0,
        far: None,
    }
}

struct Stage {
    renderer: Renderer,
    output: wgpu::Texture,
    sequence: u64,
    _gpu: crate::GpuPermit,
}

impl Stage {
    /// Two instances of a one-boned square share a pool.
    fn new() -> Self {
        Self::with(2)
    }

    /// The same, each with room for so many offsets.
    fn with(faces: u32) -> Self {
        let (permit, device, queue) = crate::shared_device();
        let config = gpu::config([16, 16], Batching::Indirect);
        let page = Page {
            size: [1, 1],
            display: [1, 1],
            layers: 1,
            mips: 1,
            format: PageFormat::Rgba8UnormSrgb,
            data: &[255; 4],
        };
        let image = Image {
            page: PageId::new(0),
            layer: 0,
        };
        let vertices = square();
        let models = [Model {
            capacity: 2,
            bones: 1,
            faces,
            parts: &[part(&vertices)],
        }];
        let scene = Scene {
            first_sequence: 0,
            epoch: Epoch::new(1),
            pages: &[page],
            materials: &[Material::unlit(image)],
            models: &models,
            overlay: None,
            fog_size: [1, 1],
        };
        let renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
        Self {
            renderer,
            output: gpu::output(&device, config),
            sequence: 0,
            _gpu: permit,
        }
    }

    fn try_admit(&mut self, name: &[u8], vertices: &[Vertex], faces: u32) -> Result<(), Error> {
        let model = Model {
            capacity: 16,
            bones: 1,
            faces,
            parts: &[part(vertices)],
        };
        let key = ResidencyKey::from_tagged(b"test.face", name);
        self.renderer.admit_model(key, &model).map(drop)
    }

    /// Admit sixteen more of a square, and tell how much of the memory budget they take.
    fn admit(&mut self, name: &[u8], vertices: &[Vertex], faces: u32) -> u64 {
        let before = self.renderer.available_budget().remaining_payload_bytes;
        self.try_admit(name, vertices, faces).unwrap();
        before - self.renderer.available_budget().remaining_payload_bytes
    }

    /// Every row of the bone table as the graphics card has it.
    fn palettes(&self) -> Vec<Bone> {
        let frame = pollster::block_on(self.renderer.snapshot(&self.output));
        frame.unwrap().palettes
    }

    fn apply(&mut self, changes: &[Delta<'_>]) {
        let batch = Batch {
            epoch: Epoch::new(1),
            sequence: self.sequence,
            changes,
        };
        self.renderer.apply(batch).unwrap();
        self.sequence += 1;
    }

    fn spawn(&mut self, id: InstanceId) {
        let pose = Transform::IDENTITY;
        let instance = Instance {
            from: pose,
            to: pose,
            radius: 2,
            tint: [1.; 4],
            cut: None,
        };
        self.apply(&[Delta::Spawn(id, instance, &[Bone::IDENTITY])]);
    }

    /// How far the corners of an instance are from where they rest, once drawn.
    fn moved(&mut self, id: InstanceId) -> Vec<[i32; 3]> {
        let target = self.output.create_view(&Default::default());
        self.renderer.draw(camera(), &target).unwrap();
        let drawn = pollster::block_on(self.renderer.samples(id)).unwrap();
        let rest = square().map(|vertex| vertex.position);
        let from_rest = |(at, rest): ([i32; 3], [i32; 3])| [0, 1, 2].map(|i| at[i] - rest[i]);
        drawn.skinned.into_iter().zip(rest).map(from_rest).collect()
    }
}

fn id(slot: u32, generation: u32) -> InstanceId {
    InstanceId {
        model: ModelId::new(0),
        slot,
        generation,
    }
}

fn lip() -> [FaceOffset; 2] {
    let moved = FaceOffset {
        position: LIP,
        normal: [0; 3],
    };
    [FaceOffset::default(), moved]
}

const REST: [i32; 3] = [0; 3];

#[test]
fn a_face_moves_only_its_own_vertices_of_its_own_instance() {
    let mut stage = Stage::new();
    let (speaker, listener) = (id(0, 1), id(1, 1));
    stage.spawn(speaker);
    stage.spawn(listener);
    assert_eq!(stage.moved(speaker), [REST; 4], "nobody has spoken");
    stage.renderer.set_face(speaker, &lip()).unwrap();
    assert_eq!(stage.moved(speaker), [REST, REST, REST, LIP]);
    assert_eq!(stage.moved(listener), [REST; 4]);
}

#[test]
fn a_face_returns_to_rest_and_a_newcomer_never_inherits_one() {
    let mut stage = Stage::new();
    stage.spawn(id(0, 1));
    stage.renderer.set_face(id(0, 1), &lip()).unwrap();
    assert_eq!(stage.moved(id(0, 1))[3], LIP);
    stage.renderer.set_face(id(0, 1), &[]).unwrap();
    assert_eq!(stage.moved(id(0, 1)), [REST; 4], "the line is over");
    stage.renderer.set_face(id(0, 1), &lip()).unwrap();
    stage.apply(&[Delta::Despawn(id(0, 1))]);
    stage.spawn(id(0, 2));
    assert_eq!(stage.moved(id(0, 2)), [REST; 4], "another hero in its slot");
}

#[test]
fn a_face_the_model_does_not_have_is_refused() {
    let mut stage = Stage::new();
    stage.spawn(id(0, 1));
    let refuse = |stage: &mut Stage, id, face: &[FaceOffset]| stage.renderer.set_face(id, face);
    let long = [FaceOffset::default(); 3];
    assert_eq!(
        refuse(&mut stage, id(0, 1), &long),
        Err(Error::Invalid("face offsets"))
    );
    let gone = id(0, 7);
    assert_eq!(refuse(&mut stage, gone, &lip()), Err(Error::Instance(gone)));
}

#[test]
fn a_face_may_move_vertices_that_no_part_of_its_model_draws() {
    let mut stage = Stage::with(5);
    stage.spawn(id(0, 1));
    let [rest, moved] = lip();
    let face = [rest, moved, moved, moved, moved];
    stage.renderer.set_face(id(0, 1), &face).unwrap();
    assert_eq!(stage.moved(id(0, 1)), [REST, REST, REST, LIP]);
}

#[test]
fn a_model_that_draws_more_of_a_face_than_it_has_is_refused() {
    let mut stage = Stage::new();
    assert_eq!(
        stage.try_admit(b"short", &square(), 1),
        Err(Error::Invalid("face vertex number"))
    );
}

#[test]
fn the_room_a_face_takes_counts_against_the_memory_budget() {
    let mut stage = Stage::new();
    let still = square().map(|vertex| Vertex { face: 0, ..vertex });
    let without = stage.admit(b"still", &still, 0);
    let with = stage.admit(b"moving", &square(), 2);
    let row = size_of::<Bone>() as u64;
    assert_eq!(with - without, 16 * row, "two offsets in each instance");
}

#[test]
fn a_held_frame_stays_whole_while_a_model_with_a_face_is_admitted() {
    let mut stage = Stage::new();
    stage.spawn(id(0, 1));
    stage.renderer.set_face(id(0, 1), &lip()).unwrap();
    assert_eq!(stage.moved(id(0, 1))[3], LIP);
    let drawn = stage.palettes();
    stage.admit(b"next", &square(), 2);
    stage.renderer.sync_slots().unwrap();
    let held = stage.palettes();
    assert_eq!(held.len(), drawn.len() + 16 * 2, "a bone and a face each");
    assert_eq!(held[..drawn.len()], drawn);
}
