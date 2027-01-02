//! What one particle renderer draws, pixel by pixel. The camera looks straight down on a view
//! from -1 to 1 across, up and toward it, unless a test has it look elsewhere.
use crate::{
    gpu,
    render::{flat_quad, fog, quad_part},
};
use gemdota_draw::{
    DecalShape, RopeShape, SheetPlayback, SheetRate, TextureLayer, TextureMix, TrailShape,
    VisibilityProxy,
};
use gemdota_particles::gpu::Particle;
use gemdota_render::{
    particles::{SpriteDraw, SpriteOrientation, SpriteShape},
    *,
};
use glam::{Mat4, Vec2, Vec3, Vec4};

const SIDE: u32 = 64;
const WHITE: [u8; 4] = [255; 4];
const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];

/// A texture of equal cells across and the sheet cut from it.
struct Strip {
    texels: Vec<u8>,
    size: [u32; 2],
    sheet: Vec<SheetSequence>,
}

impl Strip {
    fn plain(color: [u8; 4]) -> Self {
        Self::painted([1, 1], |_, _| color)
    }

    fn painted(size: [u32; 2], color: impl Fn(u32, u32) -> [u8; 4]) -> Self {
        let texels = (0..size[1]).flat_map(|y| (0..size[0]).map(move |x| (x, y)));
        Self {
            texels: texels.flat_map(|(x, y)| color(x, y)).collect(),
            size,
            sheet: Vec::new(),
        }
    }

    fn with_sheet(mut self, sequences: impl Into<Vec<SheetSequence>>) -> Self {
        self.sheet = sequences.into();
        self
    }

    fn page(&self) -> Page<'_> {
        Page {
            size: self.size,
            display: self.size,
            format: PageFormat::Rgba8UnormSrgb,
            layers: 1,
            mips: 1,
            data: &self.texels,
        }
    }
}

struct Picture {
    color: Vec<u8>,
    side: u32,
}

impl Picture {
    /// The colour at a point of the view.
    fn at(&self, [x, y]: [f32; 2]) -> [u8; 3] {
        let [column, row] = [x, -y].map(|v| ((v + 1.0) * 0.5 * self.side as f32) as u32);
        let first = ((row * self.side + column) * 4) as usize;
        [
            self.color[first],
            self.color[first + 1],
            self.color[first + 2],
        ]
    }

    /// The left, bottom, right and top of everything drawn.
    fn extent(&self) -> [f32; 4] {
        let side = self.side;
        let lit = (0..side * side).filter(|i| self.color[(i * 4) as usize..][..3] != [0; 3]);
        let mut extent = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        for i in lit {
            let to_view = |v: u32| v as f32 / side as f32 * 2.0 - 1.0;
            let [x, y] = [i % side, i / side];
            extent = [
                extent[0].min(to_view(x)),
                extent[1].min(-to_view(y + 1)),
                extent[2].max(to_view(x + 1)),
                extent[3].max(-to_view(y)),
            ];
        }
        extent
    }
}

#[track_caller]
fn assert_extent(picture: &Picture, expected: [f32; 4]) {
    let extent = picture.extent();
    let pixel = 2.0 / SIDE as f32;
    let near = extent
        .iter()
        .zip(expected)
        .all(|(a, b)| (a - b).abs() <= pixel);
    assert!(near, "drawn over {extent:?}, expected {expected:?}");
}

#[track_caller]
fn assert_color(actual: [u8; 3], expected: [u8; 3]) {
    assert_near(actual, expected, ());
}

#[track_caller]
fn assert_near(actual: [u8; 3], expected: [u8; 3], of: impl std::fmt::Debug) {
    let near = actual
        .iter()
        .zip(expected)
        .all(|(&a, b)| a.abs_diff(b) <= 2);
    assert!(near, "drew {actual:?}, expected {expected:?} of {of:?}");
}

fn particle([x, y]: [f32; 2], radius: f32) -> Particle {
    Particle {
        id: [1, 0],
        parent: [0, 0],
        position: [x, y, 0.0],
        radius,
        previous: [x, y, 0.0],
        trail_length: 0.0,
        velocity: [0.0; 3],
        age: 0.0,
        color: [1.0; 3],
        alpha: 1.0,
        normal: [0.0, 0.0, 1.0],
        alpha2: 1.0,
        rotation: 0.0,
        roll_speed: 0.0,
        yaw: 0.0,
        pitch: 0.0,
        sequence: 0,
        second_sequence: 0.0,
        lifetime: 1.0,
        unused: 0.0,
    }
}

/// A black wall over the left, bottom, right and top of the view, at a height.
type Wall = ([f32; 4], f32);

/// One renderer's particles, drawn with a texture.
type Layer<'a> = (&'a Strip, &'a [Particle], SpriteDraw);

/// Draws each strip's particles over those before it.
fn paint(layers: &[Layer<'_>]) -> Picture {
    paint_among(&[], layers)
}

/// As [`paint`], in a scene of `walls`.
fn paint_among(walls: &[Wall], layers: &[Layer<'_>]) -> Picture {
    Stage::new(SIDE, walls, layers).paint()
}

/// A scene that can change between two frames.
struct Stage {
    _gpu: crate::GpuPermit,
    device: wgpu::Device,
    renderer: Renderer,
    walls: Vec<InstanceId>,
    sequence: u64,
    environment: Option<Environment>,
    /// Which way goes to the right and which up on the picture.
    look: [Vec3; 2],
}

impl Stage {
    const EPOCH: Epoch = Epoch::new(1);

    fn new(side: u32, walls: &[Wall], layers: &[Layer<'_>]) -> Self {
        Self::on_ground(side, 0, walls, layers)
    }

    /// The first `ground` of the walls are of the map, the others of units.
    fn on_ground(side: u32, ground: usize, walls: &[Wall], layers: &[Layer<'_>]) -> Self {
        let made_of = |wall| u32::from(wall < ground);
        Self::made_of(side, made_of, Vec3::Z, walls, layers)
    }

    /// Each wall is of a unit, of the map, of light or of white glass, which are 0, 1, 2 and 3. All of
    /// them have the same normal, whichever way they face.
    fn made_of(
        side: u32,
        made_of: impl Fn(usize) -> u32,
        normal: Vec3,
        walls: &[Wall],
        layers: &[Layer<'_>],
    ) -> Self {
        let (gpu, device, queue) = crate::shared_device();
        let dark = Strip::plain([0, 0, 0, 255]);
        let bright = Strip::plain(WHITE);
        let pages: Vec<_> = layers
            .iter()
            .map(|(strip, ..)| *strip)
            .chain([&dark, &bright])
            .map(Strip::page)
            .collect();
        let vertices: Vec<_> = walls
            .iter()
            .map(|&([left, bottom, right, top], height)| {
                flat_quad(left, right, bottom, top, height).map(|vertex| Vertex {
                    normal: normal.to_array(),
                    weights: [0; 8],
                    ..vertex
                })
            })
            .collect();
        let parts = vertices.iter().enumerate();
        let parts: Vec<_> = parts
            .map(|(wall, vertices)| quad_part(made_of(wall), vertices))
            .collect();
        let black = Image {
            page: PageId::new(layers.len() as u32),
            layer: 0,
        };
        let soil = gemdota_render::Layer {
            color: black,
            ycocg: false,
            scale: 1.0,
            rotation_degrees: 0.0,
            tint: [1.0; 3],
            secondary: [0.0; 3],
            normal: None,
            specular: None,
            offset: [0.0; 2],
            scroll: [0.0; 2],
        };
        let of_the_map = Material {
            surface: Surface::MultiBlend,
            terrain: Some([soil; 4]),
            ..Material::unlit(black)
        };
        let [of_light, of_glass] = [Blend::Additive, Blend::Alpha].map(|blend| Material {
            blend,
            ..Material::unlit(Image {
                page: PageId::new(layers.len() as u32 + 1),
                layer: 0,
            })
        });
        let models: Vec<_> = parts
            .iter()
            .map(|parts| Model {
                capacity: 1,
                bones: 0,
                faces: 0,
                parts,
            })
            .collect();
        let scene = Scene {
            epoch: Self::EPOCH,
            first_sequence: 0,
            pages: &pages,
            materials: &[Material::unlit(black), of_the_map, of_light, of_glass],
            models: &models,
            overlay: None,
            fog_size: [1, 1],
        };
        let config = gpu::config([side; 2], Batching::Indirect);
        let walls = (0..walls.len() as u32).map(|wall| InstanceId {
            model: ModelId::new(wall),
            slot: 0,
            generation: 1,
        });
        let mut stage = Self {
            _gpu: gpu,
            renderer: Renderer::new(&device, &queue, config, &scene).unwrap(),
            device,
            walls: walls.collect(),
            sequence: 0,
            environment: None,
            look: [Vec3::X, Vec3::Y],
        };
        let standing = Instance {
            from: Transform::IDENTITY,
            to: Transform::IDENTITY,
            radius: 2,
            tint: [1.0; 4],
            cut: None,
        };
        stage.change_walls(|wall| Delta::Spawn(wall, standing, &[]));
        stage.put(layers);
        stage
    }

    fn apply(&mut self, changes: &[Delta<'_>]) {
        let batch = Batch {
            epoch: Self::EPOCH,
            sequence: self.sequence,
            changes,
        };
        self.renderer.apply(batch).unwrap();
        self.sequence += 1;
    }

    fn change_walls(&mut self, change: impl Fn(InstanceId) -> Delta<'static>) {
        let changes: Vec<_> = self.walls.iter().copied().map(change).collect();
        if !changes.is_empty() {
            self.apply(&changes);
        }
    }

    fn put(&mut self, layers: &[Layer<'_>]) {
        let mut rows = Vec::new();
        let mut draws = Vec::new();
        for (index, (strip, particles, draw)) in layers.iter().enumerate() {
            let page = PageId::new(index as u32);
            if !strip.sheet.is_empty() {
                self.renderer.set_page_sheet(page, &strip.sheet).unwrap();
            }
            rows.extend_from_slice(particles);
            draws.push(SpriteDraw {
                page,
                count: particles.len() as u32,
                ignore_fow: true,
                ..*draw
            });
        }
        self.renderer
            .set_particles(Self::EPOCH, &rows, &draws)
            .unwrap();
    }

    fn paint(&mut self) -> Picture {
        let size = self.renderer.size();
        let output = gpu::output(&self.device, gpu::config(size, Batching::Indirect));
        let [right, up] = self.look;
        let ahead = up.cross(right);
        let rows = [
            right.extend(0.0),
            up.extend(0.0),
            (ahead * 0.5).extend(0.5),
            Vec4::W,
        ];
        let projection = Mat4::from_cols_array_2d(&rows.map(|row| row.to_array())).transpose();
        let view = View {
            environment: self.environment,
            sample: Sample::END,
            view_projection: projection.to_cols_array_2d(),
            light_projection: Mat4::IDENTITY.to_cols_array_2d(),
            eye: ahead.to_array().map(|along| along as i32 * -1000 * 65536),
            light_direction: [0.0, 0.0, 1.0],
            sun: [1.0; 3],
            ambient: [0.0; 3],
            fog_bounds: [-1.0, -1.0, 2.0, 2.0],
            fog_light: 1.0,
            exposure: 1.0,
        };
        let target = output.create_view(&Default::default());
        self.renderer.draw(view, &target).unwrap();
        let snapshot = pollster::block_on(self.renderer.snapshot(&output)).unwrap();
        Picture {
            color: snapshot.color,
            side: size[0],
        }
    }
}

fn sequence(frames: impl Into<Vec<SheetFrame>>) -> SheetSequence {
    SheetSequence {
        clamp: true,
        frames: frames.into(),
    }
}

/// A 16x8 texture whose left half is a cell with one 2x2 white spot on red. The spot is a quarter
/// across and down the cell.
fn spot() -> Strip {
    let spot = |x, y| (2..4).contains(&x) && (2..4).contains(&y);
    let frame = SheetFrame {
        cell: [0.0, 0.0, 0.5, 1.0],
        crop: [0.125, 0.25, 0.25, 0.5],
    };
    Strip::painted([16, 8], |x, y| if spot(x, y) { WHITE } else { RED })
        .with_sheet([sequence([frame])])
}

/// The game trims the empty borders off a sheet's frames. What is left keeps the size and the
/// place it had in the whole frame.
#[test]
fn a_trimmed_frame_keeps_its_place_and_size_on_the_card() {
    let picture = paint(&[(&spot(), &[particle([0.0; 2], 0.8)], SpriteDraw::default())]);
    assert_extent(&picture, [-0.4, 0.0, 0.0, 0.4]);
    assert_color(picture.at([-0.2, 0.2]), [255; 3]);
}

/// What was trimmed off a frame may have no place in the texture at all.
#[test]
fn a_trimmed_frame_may_have_borders_beyond_the_edge_of_its_texture() {
    let frame = SheetFrame {
        cell: [-0.25, -0.5, 0.75, 1.5],
        crop: [0.125, 0.25, 0.25, 0.5],
    };
    let strip = spot().with_sheet([sequence([frame])]);
    let picture = paint(&[(&strip, &[particle([0.0; 2], 0.8)], SpriteDraw::default())]);
    assert_extent(&picture, [-0.2, 0.0, 0.0, 0.2]);
    assert_color(picture.at([-0.1, 0.1]), [255; 3]);
}

/// A mirrored texture mirrors where its trimmed frame goes too.
#[test]
fn a_mirrored_texture_mirrors_the_place_of_a_trimmed_frame() {
    let mut draw = SpriteDraw::default();
    draw.look.base.scale = [-1.0, 1.0];
    let picture = paint(&[(&spot(), &[particle([0.0; 2], 0.8)], draw)]);
    assert_extent(&picture, [0.0, 0.0, 0.4, 0.4]);
}

/// While one frame turns into the next, the card shows as much as either needs.
#[test]
fn a_card_between_two_trimmed_frames_covers_both() {
    let cell = [0.0, 0.0, 1.0, 1.0];
    let left = [0.0, 0.0, 0.25, 0.25];
    let right = [0.75, 0.75, 1.0, 1.0];
    let frames = [left, right].map(|crop| SheetFrame { cell, crop });
    let strip = Strip::plain(WHITE).with_sheet([sequence(frames)]);
    let mut draw = SpriteDraw::default();
    draw.look.playback = SheetPlayback {
        rate: SheetRate::Sequences(1.0),
        blend_frames: true,
    };
    let halfway = Particle {
        age: 0.25,
        ..particle([0.0; 2], 0.8)
    };
    let picture = paint(&[(&strip, &[halfway], draw)]);
    assert_extent(&picture, [-0.8, -0.8, 0.8, 0.8]);
}

#[test]
fn a_sheet_shows_the_frame_its_particle_has_aged_to() {
    let cells = [[0.0, 0.0, 0.5, 1.0], [0.5, 0.0, 1.0, 1.0]];
    let frames = cells.map(SheetFrame::whole);
    let strip = Strip::painted([16, 1], |x, _| if x < 8 { RED } else { BLUE })
        .with_sheet([sequence(frames)]);
    let aged = |x: f32, age: f32| Particle {
        age,
        ..particle([x, 0.0], 0.2)
    };
    let mut draw = SpriteDraw::default();
    draw.look.playback.rate = SheetRate::Sequences(1.0);
    let picture = paint(&[(&strip, &[aged(-0.5, 0.1), aged(0.5, 0.9)], draw)]);
    assert_color(picture.at([-0.5, 0.0]), [255, 0, 0]);
    assert_color(picture.at([0.5, 0.0]), [0, 0, 255]);
}

/// A texture of one colour a cell and a sheet of `sequences`, each the cells it plays.
fn palette(colors: &[[u8; 4]], sequences: &[&[usize]]) -> Strip {
    let edge = |n: usize| n as f32 / colors.len() as f32;
    let cell = |&n: &usize| SheetFrame::whole([edge(n), 0.0, edge(n + 1), 1.0]);
    let played = |cells: &&[usize]| sequence(cells.iter().map(cell).collect::<Vec<_>>());
    Strip::painted([8 * colors.len() as u32, 1], |x, _| colors[x as usize / 8])
        .with_sheet(sequences.iter().map(played).collect::<Vec<_>>())
}

/// Draws particles that have a second texture take the place of their first.
fn paint_layered(base: &Strip, over: &Strip, particles: &[Particle]) -> Picture {
    let mut draw = SpriteDraw::default();
    draw.look.playback.rate = SheetRate::Sequences(1.0);
    draw.look.layer = Some(TextureLayer {
        page: PageId::new(0),
        mix: TextureMix::default(),
        blend: 2,
    });
    let elsewhere = [particle([9.0; 2], 0.1)];
    paint(&[
        (over, &elsewhere, SpriteDraw::default()),
        (base, particles, draw),
    ])
}

/// Each texture of a card has a sheet of its own, and a particle has a sequence number for each.
#[test]
fn a_second_texture_shows_the_second_sequence_number_of_its_own_sheet() {
    let base = palette(&[WHITE, WHITE], &[&[0], &[1]]);
    let over = palette(&[RED, GREEN, BLUE], &[&[0], &[1], &[2]]);
    let numbered = |x: f32, sequence, second_sequence| Particle {
        sequence,
        second_sequence,
        ..particle([x, 0.0], 0.2)
    };
    let picture = paint_layered(
        &base,
        &over,
        &[numbered(-0.5, 0, 2.0), numbered(0.5, 1, 3.0)],
    );
    assert_color(picture.at([-0.5, 0.0]), [0, 0, 255]);
    // A number past the sheet's last is its first.
    assert_color(picture.at([0.5, 0.0]), [255, 0, 0]);
}

#[test]
fn a_second_texture_without_a_sheet_shows_whole() {
    let base = palette(&[WHITE, WHITE], &[&[0], &[1]]);
    let over = Strip::painted([16, 1], |x, _| if x < 8 { RED } else { BLUE });
    let picture = paint_layered(&base, &over, &[particle([0.0; 2], 0.8)]);
    assert_color(picture.at([-0.4, 0.0]), [255, 0, 0]);
    assert_color(picture.at([0.4, 0.0]), [0, 0, 255]);
}

#[test]
fn a_second_texture_plays_its_own_frames() {
    let over = palette(&[RED, BLUE], &[&[0, 1]]);
    let aged = |x: f32, age: f32| Particle {
        age,
        ..particle([x, 0.0], 0.2)
    };
    let particles = [aged(-0.5, 0.1), aged(0.5, 0.9)];
    let picture = paint_layered(&Strip::plain(WHITE), &over, &particles);
    assert_color(picture.at([-0.5, 0.0]), [255, 0, 0]);
    assert_color(picture.at([0.5, 0.0]), [0, 0, 255]);
}

/// A card of one texel, over another where `over` tells how.
fn paint_texel(texel: [u8; 4], channels: u8, over: Option<([u8; 4], u8)>) -> [u8; 3] {
    let mut draw = SpriteDraw::default();
    draw.look.base.channels = channels;
    draw.look.layer = over.map(|(_, blend)| TextureLayer {
        page: PageId::new(0),
        mix: TextureMix::default(),
        blend,
    });
    let second = Strip::plain(over.map_or(WHITE, |(texel, _)| texel));
    let elsewhere = [particle([9.0; 2], 0.1)];
    paint(&[
        (&second, &elsewhere, SpriteDraw::default()),
        (
            &Strip::plain(WHITE),
            &[shaded(GROUND, 1.0)],
            SpriteDraw::default(),
        ),
        (&Strip::plain(texel), &[particle([0.0; 2], 1.0)], draw),
    ])
    .at([0.0; 2])
}

/// A plain card that makes the same picture.
fn paint_plain([r, g, b, alpha]: [f32; 4]) -> [u8; 3] {
    let cards = [shaded(GROUND, 1.0), shaded([r, g, b], alpha)];
    paint(&[(&Strip::plain(WHITE), &cards, SpriteDraw::default())]).at([0.0; 2])
}

const GROUND: [f32; 3] = [0.1, 0.3, 0.2];

fn shaded(color: [f32; 3], alpha: f32) -> Particle {
    Particle {
        color,
        alpha,
        ..particle([0.0; 2], 1.0)
    }
}

#[test]
fn a_texture_gives_a_card_what_stock_names_its_channels_for() {
    use heatel::particle::TextureChannels as C;
    let texel = [255, 188, 0, 128];
    let [r, g, b, a] = [1.0, 0.503, 0.0, 0.502];
    let light = 0.299 * r + 0.587 * g + 0.114 * b;
    let masked = |share: f32| [r, g, b].map(|v| 1.0 + (v - 1.0) * share);
    for (channels, [red, green, blue], alpha) in [
        (C::Rgb, [r, g, b], 1.0),
        (C::Rgba, [r, g, b], a),
        (C::A, [1.0; 3], a),
        (C::RgbA, [r, g, b], a),
        (C::RgbAlphaMask, masked(a), 1.0),
        (C::RgbRgbMask, masked(light), 1.0),
        (C::RgbaRgbAlpha, [r, g, b], light),
        (C::ARgbAlpha, [1.0; 3], light),
        (C::RgbARgbAlpha, [1.0; 3], light),
        (C::R, [r; 3], 1.0),
        (C::G, [g; 3], 1.0),
        (C::B, [b; 3], 1.0),
        (C::RAlpha, [r; 3], r),
        (C::GAlpha, [g; 3], g),
        (C::BAlpha, [b; 3], b),
    ] {
        let drawn = paint_texel(texel, channels as u8, None);
        assert_near(drawn, paint_plain([red, green, blue, alpha]), channels);
    }
}

#[test]
fn a_second_texture_goes_over_the_first_as_stock_names_its_blend() {
    use heatel::particle::LayerBlend as B;
    let (first, second) = ([255, 188, 0, 255], [188, 188, 255, 128]);
    let (under, over) = ([1.0, 0.503, 0.0, 1.0], [0.503, 0.503, 1.0, 0.502]);
    let each = |mix: fn(f32, f32) -> f32| -> [f32; 4] {
        std::array::from_fn(|channel| mix(under[channel], over[channel]).clamp(0.0, 1.0))
    };
    let light = 0.2125 * over[0] + 0.7154 * over[1] + 0.0721 * over[2];
    let [r, g, b, _] = under.map(|v| v * light);
    for (blend, made) in [
        (B::Multiply, each(|under, over| under * over)),
        (B::Mod2x, each(|under, over| under * over * 2.0)),
        (B::Replace, over),
        (B::Add, each(|under, over| under + over)),
        (B::Subtract, each(|under, over| under - over)),
        (B::Average, each(|under, over| (under + over) * 0.5)),
        (B::Luminance, [r, g, b, over[3]]),
    ] {
        let drawn = paint_texel(first, 1, Some((second, blend as u8)));
        assert_near(drawn, paint_plain(made), blend);
    }
}

/// A white glow over the whole view, drawn over everything, that is measured by a square about a
/// point of the view.
fn glow(center: [f32; 3], change: impl FnOnce(&mut VisibilityProxy)) -> SpriteDraw {
    let mut proxy = VisibilityProxy {
        center,
        radius: 0.25,
        strength: 1.0,
        alpha: [0.0, 1.0],
        size: [1.0, 1.0],
    };
    change(&mut proxy);
    let mut draw = SpriteDraw::default();
    draw.look.ignore_depth = true;
    draw.look.visibility = Some(proxy);
    draw
}

/// Particles that feed the bloom and nothing else, over a floor and under `walls`.
fn shine(walls: &[Wall], particles: &[Particle]) -> Picture {
    let white = Strip::plain(WHITE);
    let mut draw = SpriteDraw::default();
    draw.look.bloom_only = true;
    let floor = (EVERYWHERE, -0.5);
    let walls: Vec<_> = [floor].iter().chain(walls).copied().collect();
    let mut stage = Stage::new(SIDE, &walls, &[(&white, particles, draw)]);
    let dark = stage.paint();
    assert!(dark.color.chunks(4).all(|pixel| pixel[..3] == [0; 3]));
    stage.environment = Some(Environment {
        bloom_scale: 20.0,
        fog_start: 10_000.0,
        fog_end: 20_000.0,
        fog_exponent: 2.0,
        color_lut_enabled: false,
        ..Environment::default()
    });
    stage.paint()
}

/// Build 7029 draws some particles for its bloom alone, a quarter of the scene across, and blurs
/// them with the rest of it: a Radiant tower gathers wisps without an edge before it fires.
#[test]
fn a_particle_that_only_feeds_the_bloom_shows_as_a_blur() {
    let texel = 8.0 / SIDE as f32;
    let picture = shine(&[], &[particle([texel / 2.0; 2], texel / 2.0)]);
    // The light the stock blur leaves so many texels away along a side.
    let spread = [0.319224, 0.231805, 0.088756, 0.017919, 0.001908];
    // A pixel lies an eighth of a texel off the middle of one.
    let at = |n: usize| spread[n] * 0.875 + spread[n + 1] * 0.125;
    for away in 0..4 {
        let card = Particle {
            color: [at(0) * at(away); 3],
            ..particle([0.0; 2], 0.5)
        };
        let as_bright = paint(&[(&Strip::plain(WHITE), &[card], SpriteDraw::default())]);
        assert_color(
            picture.at([texel * (away as f32 + 0.5), texel / 2.0]),
            as_bright.at([0.0; 2]),
        );
    }
}

#[test]
fn a_wall_hides_what_feeds_the_bloom_behind_it() {
    let wall = (RIGHT_HALF, 0.5);
    let picture = shine(&[wall], &[-0.5, 0.5].map(|x| particle([x, 0.0], 0.25)));
    assert!(picture.at([-0.5, 0.0])[0] > 200);
    assert_eq!(picture.at([0.5, 0.0]), [0; 3]);
}

const EVERYWHERE: [f32; 4] = [-1.0, -1.0, 1.0, 1.0];
const RIGHT_HALF: [f32; 4] = [0.0, -1.0, 1.0, 1.0];

/// The water of a sweep lies flat a few units above the ground. In build 7029 such a card fades by how
/// far that is along the view, and it was as bright as ever down to the ground.
#[test]
fn a_card_fades_as_it_comes_near_to_what_is_behind_it() {
    let white = Strip::plain(WHITE);
    let all = [particle([0.0; 2], 1.0)];
    let drawn = |walls: &[Wall], feather, alpha_scale| {
        let mut draw = SpriteDraw {
            alpha_scale,
            ..SpriteDraw::default()
        };
        draw.look.feather = feather;
        paint_among(walls, &[(&white, &all, draw)]).at([0.0; 2])
    };
    // The card is at 0 and the wall half a unit behind it.
    let behind = [(EVERYWHERE, -0.5)];
    let faded = |feather| drawn(&behind, Some(feather), 1.0);
    let as_faint_as = |share| drawn(&behind, None, share);
    assert_color(faded([0.0, 0.25]), as_faint_as(1.0));
    assert_color(faded([0.0, 1.0]), as_faint_as(0.5));
    assert_color(faded([0.25, 1.25]), as_faint_as(0.25));
    assert_color(faded([0.75, 1.0]), as_faint_as(0.0));
    // There is nothing to be near to.
    assert_color(drawn(&[], Some([0.75, 1.0]), 1.0), [255; 3]);
}

/// Build 7029 draws an impact flash over the unit it hits, yet only as far as the point it
/// flashes from is in sight.
#[test]
fn a_glow_over_everything_dims_as_a_wall_hides_the_point_it_comes_from() {
    let drawn = |walls: &[Wall], draw| {
        let all = [particle([0.0; 2], 1.0)];
        paint_among(walls, &[(&Strip::plain(WHITE), &all, draw)]).at([-0.9, 0.9])
    };
    let shown = |walls: &[Wall]| drawn(walls, glow([0.0; 3], |_| {}));
    assert_color(shown(&[]), [255; 3]);
    assert_color(shown(&[(EVERYWHERE, 0.5)]), [0; 3]);
    assert_color(shown(&[(EVERYWHERE, -0.5)]), [255; 3]);
    let half = [(RIGHT_HALF, 0.5)];
    let faint = SpriteDraw {
        alpha_scale: 0.5,
        ..SpriteDraw::default()
    };
    assert_color(shown(&half), drawn(&half, faint));
}

/// The square stands its radius before its point, so the surface a glow sits in does not hide it. How
/// far before that surface the glow itself is drawn makes no difference to it.
#[test]
fn a_glow_just_under_a_surface_is_in_sight() {
    let all = [particle([0.0; 2], 1.0)];
    let shown = |radius, depth_bias| {
        let mut draw = glow([0.0; 3], |proxy| proxy.radius = radius);
        draw.look.ignore_depth = depth_bias == 0.0;
        draw.look.depth_bias = depth_bias;
        paint_among(&[(EVERYWHERE, 0.3)], &[(&Strip::plain(WHITE), &all, draw)]).at([0.0; 2])
    };
    assert_color(shown(0.4, 0.0), [255; 3]);
    assert_color(shown(0.2, 0.0), [0; 3]);
    assert_color(shown(0.4, 0.5), [255; 3]);
    assert_color(shown(0.4, 0.1), [0; 3]);
    assert_color(shown(0.2, 0.5), [0; 3]);
}

/// The scales go from their first to their second value as more of the square is in sight, and only as
/// far as its strength has them.
#[test]
fn a_share_in_sight_maps_onto_the_alpha_and_size_an_asset_gives() {
    let all = [particle([0.0; 2], 0.8)];
    let shown = |walls: &[Wall], change: fn(&mut VisibilityProxy)| {
        let draw = glow([0.0; 3], change);
        paint_among(walls, &[(&Strip::plain(WHITE), &all, draw)])
    };
    let half = [(RIGHT_HALF, 0.5)];
    let weak: fn(&mut VisibilityProxy) = |proxy| proxy.strength = 0.5;
    assert_color(
        shown(&[], weak).at([0.0; 2]),
        shown(&half, |_| {}).at([0.0; 2]),
    );
    let sized: fn(&mut VisibilityProxy) = |proxy| {
        proxy.alpha = [1.0, 1.0];
        proxy.size = [0.5, 1.0];
    };
    assert_extent(&shown(&[], sized), [-0.8, -0.8, 0.8, 0.8]);
    assert_extent(&shown(&half, sized), [-0.6, -0.6, 0.6, 0.6]);
    assert_extent(&shown(&[(EVERYWHERE, 0.5)], sized), [-0.4, -0.4, 0.4, 0.4]);
}

/// A point off the screen cannot be seen.
#[test]
fn a_glow_from_beyond_the_view_is_out_of_sight() {
    let all = [particle([0.0; 2], 1.0)];
    let draw = glow([2.0, 0.0, 0.0], |_| {});
    assert_color(
        paint(&[(&Strip::plain(WHITE), &all, draw)]).at([0.0; 2]),
        [0; 3],
    );
}

/// The depth a point is looked for in is that of the frame being drawn, also once its size has
/// changed.
#[test]
fn a_glow_shows_after_a_resize_when_nothing_hides_it_any_more() {
    let (white, all) = (Strip::plain(WHITE), [particle([0.0; 2], 1.0)]);
    let layers = [(&white, all.as_slice(), glow([0.0; 3], |_| {}))];
    let mut stage = Stage::new(SIDE / 2, &[(EVERYWHERE, 0.5)], &layers);
    assert_color(stage.paint().at([0.0; 2]), [0; 3]);
    stage.renderer.resize([SIDE; 2]).unwrap();
    stage.change_walls(Delta::Despawn);
    assert_color(stage.paint().at([0.0; 2]), [255; 3]);
}

/// Each blend as a shade, a black card of that opacity, under a light that only adds.
#[test]
fn a_blend_leaves_the_shade_and_adds_the_light_that_make_it() {
    let white = Strip::plain(WHITE);
    let card = |color: [f32; 3], alpha: f32| Particle {
        color,
        alpha,
        ..particle([0.0; 2], 1.0)
    };
    let drawn = |blend| SpriteDraw {
        blend,
        ..SpriteDraw::default()
    };
    let [behind, flame] = [[0.1, 0.3, 0.2], [0.4, 0.1, 0.05]];
    let ground = card(behind, 1.0);
    for (blend, shade, light) in [
        (Blend::Alpha, 0.5, 0.5),
        (Blend::Additive, 0.0, 0.5),
        (Blend::BlendAdd, 0.5, 1.0),
        (Blend::HalfBlendAdd, 0.25, 0.5),
        (Blend::NegHalfBlendAdd, 0.25, 0.75),
    ] {
        let blended = paint(&[
            (&white, &[ground], drawn(Blend::Alpha)),
            (&white, &[card(flame, 0.5)], drawn(blend)),
        ]);
        let made = paint(&[
            (
                &white,
                &[ground, card([0.0; 3], shade)],
                drawn(Blend::Alpha),
            ),
            (&white, &[card(flame, light)], drawn(Blend::Additive)),
        ]);
        assert_color(blended.at([0.0; 2]), made.at([0.0; 2]));
    }
}

/// The vertex shader of the sprite card of build 7029 has the top of what lies on the ground to the
/// east and its right side to the south, and turns it to the left from there. A ring of arrows about
/// a hero points the right way only so. The other kinds of cards start from axes of their own there,
/// and two of them have their right side where the left one is for who looks at them.
#[test]
fn a_card_on_the_ground_turns_its_top_from_the_east_to_the_left() {
    use SpriteOrientation::{ParticleNormal, ScreenToNormal, ScreenZ, WorldZ};
    let from_above = [Vec3::X, Vec3::Y];
    let from_the_south = [Vec3::X, Vec3::Z];
    let up = Vec3::Z;
    for (orientation, normal, look, [right, top]) in [
        (WorldZ, up, from_above, [Vec3::NEG_Y, Vec3::X]),
        // One that lies along the ground by its normal has its top to the north.
        (ParticleNormal, up, from_above, [Vec3::NEG_X, Vec3::Y]),
        (
            ParticleNormal,
            Vec3::NEG_Y,
            from_the_south,
            [Vec3::NEG_Z, Vec3::NEG_X],
        ),
        (ScreenZ, up, from_the_south, [Vec3::NEG_X, up]),
        (ScreenToNormal, Vec3::X, from_the_south, [Vec3::X, up]),
    ] {
        let draw = SpriteDraw {
            orientation,
            ..SpriteDraw::default()
        };
        let on_picture = |way: Vec3| Vec2::from(look.map(|axis| way.dot(axis)));
        expect_axes(draw, normal, look, [right, top].map(on_picture));
    }
}

/// Draws a card with a colour in each corner that has turned by several angles, and looks for the
/// corners where its right side and its top go on the picture.
#[track_caller]
fn expect_axes(draw: SpriteDraw, normal: Vec3, look: [Vec3; 2], [right, top]: [Vec2; 2]) {
    let [red, green, blue, grey] = [[255, 0, 0], [0, 255, 0], [0, 0, 255], [188, 188, 188]];
    let texels = [red, green, blue, grey].map(|[r, g, b]| [r, g, b, 255]);
    let picture = Strip {
        size: [2, 2],
        texels: texels.concat(),
        ..Strip::plain(WHITE)
    };
    for degrees in [0.0_f32, 90.0, 30.0, -120.0] {
        let angle = degrees.to_radians();
        let turned = Particle {
            rotation: angle,
            normal: normal.to_array(),
            ..particle([0.0; 2], 1.0)
        };
        let mut stage = Stage::new(SIDE, &[], &[(&picture, &[turned], draw)]);
        stage.look = look;
        let drawn = stage.paint();
        drop(stage);
        // The middle of each quarter.
        let at = |across: f32, along: f32| {
            let [cos, sin] = [libm::cosf(angle), libm::sinf(angle)];
            let [side, ahead] = [right * cos + top * sin, top * cos - right * sin];
            drawn.at((side * across + ahead * along).to_array())
        };
        let quarters = [at(-0.6, 0.6), at(0.6, 0.6), at(-0.6, -0.6)];
        let whole = [red, green, blue].map(|c| c.map(|v| f32::from(v) / 255.0));
        for (quarter, [r, g, b]) in quarters.into_iter().zip(whole) {
            let of = (draw.orientation, normal, degrees);
            assert_near(quarter, paint_plain([r, g, b, 1.0]), of);
        }
    }
}

/// Middle grey leaves what is behind as it is, white doubles it and black puts it out.
#[test]
fn a_modulating_particle_scales_what_is_behind_by_twice_its_texture() {
    let ground = Particle {
        color: [0.1, 0.3, 0.2],
        ..particle([0.0; 2], 1.0)
    };
    let white = Strip::plain(WHITE);
    let over = |texel: u8, alpha: f32| {
        let modulating = Particle {
            alpha,
            ..particle([0.0; 2], 1.0)
        };
        let draw = SpriteDraw {
            blend: Blend::Mod2x,
            ..SpriteDraw::default()
        };
        let strip = Strip::plain([texel, texel, texel, 255]);
        paint(&[
            (&white, &[ground], SpriteDraw::default()),
            (&strip, &[modulating], draw),
        ])
        .at([0.0; 2])
    };
    let additive = SpriteDraw {
        blend: Blend::Additive,
        ..SpriteDraw::default()
    };
    let once = paint(&[(&white, &[ground], additive)]).at([0.0; 2]);
    let twice = paint(&[(&white, &[ground, ground], additive)]).at([0.0; 2]);
    assert_color(over(128, 1.0), once);
    assert_color(over(255, 1.0), twice);
    assert_color(over(0, 1.0), [0; 3]);
    assert_color(over(255, 0.0), once);
}

/// The stock sprite card holds a colour to white before it blends it, but never one that scales what
/// is behind: a faint card of a bright fire lights up the ground. What it draws into holds no more
/// than white, so that one card at most doubles what was there.
#[test]
fn a_bright_modulating_particle_doubles_what_is_behind_however_faint_it_is() {
    let (white, ground) = (Strip::plain(WHITE), [0.05, 0.1, 0.02]);
    let mut light = SpriteDraw {
        blend: Blend::Mod2x,
        overbright: 10.0,
        ..SpriteDraw::default()
    };
    light.look.saturate = true;
    // A particle goes from the grey that changes nothing to its colour as far as it is opaque, and
    // in each channel as far as the colour is bright.
    let colour = [10.0, 0.5 + (5.0 - 0.5) * 0.5, 0.5];
    for alpha in [0.05, 0.25] {
        let layers: [Layer<'_>; 2] = [
            (&white, &[shaded(ground, 1.0)], SpriteDraw::default()),
            (&white, &[shaded([1.0, 0.5, 0.0], alpha)], light),
        ];
        let [r, g, b] = std::array::from_fn(|channel| {
            let drawn: f32 = 0.5 + (colour[channel] - 0.5) * alpha;
            ground[channel] * drawn.min(1.0) * 2.0
        });
        let lit = paint_plain([r, g, b, 1.0]);
        assert_near(paint(&layers).at([0.0; 2]), lit, alpha);
    }
}

/// Compression lifts middle grey a little. However many such cards lie over each other, what is
/// behind them shows as it is.
#[test]
fn compressed_middle_grey_leaves_what_is_behind_alone() {
    let (white, grey) = (Strip::plain(WHITE), Strip::plain([129, 130, 129, 255]));
    let ground = [shaded(GROUND, 1.0)];
    let modulating = SpriteDraw {
        blend: Blend::Mod2x,
        ..SpriteDraw::default()
    };
    let behind = (&white, ground.as_slice(), SpriteDraw::default());
    let bare = paint(&[behind]);
    let covered = paint(&[behind, (&grey, &[particle([0.0; 2], 1.0); 16], modulating)]);
    assert_color(covered.at([0.0; 2]), bare.at([0.0; 2]));
}

/// A trail drawn as long as its particle's speed for its trail length, however long that is.
fn trail(change: impl FnOnce(&mut TrailShape)) -> SpriteDraw {
    let mut shape = TrailShape {
        least: 0.0,
        most: 100.0,
        length_scale: 1.0,
        fade_in: 0.0,
        per_step: false,
        radius_to_length: 1.0,
        forward_shift: 0.0,
        head_radius: 1.0,
        tail_radius: 1.0,
        tail_color: [1.0; 3],
        tail_alpha: 1.0,
    };
    change(&mut shape);
    let mut draw = SpriteDraw::default();
    draw.look.shape = SpriteShape::Trail(shape);
    draw
}

/// Half way across the view, moving right at 2 a second for half a second of trail.
fn dart() -> Particle {
    Particle {
        velocity: [2.0, 0.0, 0.0],
        trail_length: 0.5,
        ..particle([0.5, 0.0], 0.1)
    }
}

#[test]
fn a_trail_stretches_back_along_the_way_its_particle_came() {
    let white = Strip::plain(WHITE);
    let drawn = |particle: Particle, draw| paint(&[(&white, &[particle], draw)]);
    assert_extent(&drawn(dart(), trail(|_| {})), [-0.5, -0.1, 0.5, 0.1]);
    let climbing = Particle {
        velocity: [0.0, 2.0, 0.0],
        position: [0.0, 0.5, 0.0],
        previous: [0.0, 0.5, 0.0],
        ..dart()
    };
    assert_extent(&drawn(climbing, trail(|_| {})), [-0.1, -0.5, 0.1, 0.5]);
    let still = Particle {
        velocity: [0.0; 3],
        ..dart()
    };
    assert_color(drawn(still, trail(|_| {})).at([0.45, 0.0]), [0; 3]);
}

#[test]
fn a_trail_keeps_between_its_least_and_its_most_length() {
    let white = Strip::plain(WHITE);
    let extent =
        |change: fn(&mut TrailShape)| paint(&[(&white, &[dart()], trail(change))]).extent();
    let length = |change| {
        let [left, _, right, _] = extent(change);
        right - left
    };
    let near = |a: f32, b: f32| (a - b).abs() <= 2.0 / SIDE as f32;
    assert!(near(length(|t| t.most = 0.5), 0.5));
    assert!(near(length(|t| t.least = 1.25), 1.25));
    assert!(near(length(|t| t.length_scale = 0.75), 0.75));
}

/// An asset may ask for the way a particle moved in its last step in place of its speed. The trail
/// is then no longer at a lower rate of steps.
#[test]
fn a_trail_measured_by_the_step_ignores_how_fast_its_particle_is() {
    let moved = Particle {
        previous: [0.4, 0.0, 0.0],
        trail_length: 6.0,
        age: 1.0,
        ..dart()
    };
    let mut draw = trail(|shape| shape.per_step = true);
    draw.clock.step = 0.01;
    let picture = paint(&[(&Strip::plain(WHITE), &[moved], draw)]);
    assert_extent(&picture, [-0.1, -0.1, 0.5, 0.1]);
}

/// A trail grows to its length while its particle is young.
#[test]
fn a_young_particle_has_a_shorter_trail() {
    let young = Particle { age: 0.1, ..dart() };
    let draw = trail(|shape| shape.fade_in = 0.4);
    let picture = paint(&[(&Strip::plain(WHITE), &[young], draw)]);
    assert_extent(&picture, [0.25, -0.1, 0.5, 0.1]);
}

#[test]
fn a_trail_narrows_to_the_width_of_its_tail() {
    let draw = trail(|shape| shape.tail_radius = 0.0);
    let picture = paint(&[(&Strip::plain(WHITE), &[dart()], draw)]);
    let edge = [0.4, 0.0, -0.4].map(|x| picture.at([x, 0.07])[0]);
    assert_eq!(edge, [255, 0, 0]);
    assert_color(picture.at([0.0; 2]), [255; 3]);
}

#[test]
fn a_trail_turns_into_the_colour_and_the_opacity_of_its_tail() {
    let ends = |change: fn(&mut TrailShape)| {
        let picture = paint(&[(&Strip::plain(WHITE), &[dart()], trail(change))]);
        [0.45, -0.45].map(|x| picture.at([x, 0.0]))
    };
    let [head, tail] = ends(|shape| shape.tail_color = [1.0, 0.0, 0.0]);
    assert!(
        head[1] > 240 && tail[1] < 80,
        "{head:?} at the head, {tail:?} at the tail"
    );
    assert_eq!(tail[0], 255);
    let [head, tail] = ends(|shape| shape.tail_alpha = 0.0);
    assert!(
        head[0] > 240 && tail[0] < 80,
        "{head:?} at the head, {tail:?} at the tail"
    );
}

fn rope(change: impl FnOnce(&mut RopeShape)) -> SpriteDraw {
    let mut shape = RopeShape {
        closed: false,
        pieces: 4,
        texture_length: 1.0,
        texture_offset: 0.0,
        texture_scroll: 0.0,
    };
    change(&mut shape);
    let mut draw = SpriteDraw::default();
    draw.look.shape = SpriteShape::Rope(shape);
    draw
}

/// A rope runs through its particles from the oldest to the youngest. Only a closed one goes on
/// from there to the oldest.
#[test]
fn a_rope_joins_its_particles_in_the_order_of_their_birth() {
    let corners = [[0.5, 0.5], [-0.5, 0.5], [-0.5, -0.5], [0.5, -0.5]];
    let knots = corners.map(|at| particle(at, 0.1));
    let drawn = |closed| {
        let draw = rope(|shape| shape.closed = closed);
        paint(&[(&Strip::plain(WHITE), &knots, draw)])
    };
    let sides = [[0.0, 0.57], [-0.6, 0.0], [0.0, -0.57], [0.6, 0.0]];
    let open = drawn(false);
    assert_eq!(sides.map(|at| open.at(at)[0]), [255, 255, 255, 0]);
    let closed = drawn(true);
    assert_eq!(sides.map(|at| closed.at(at)[0]), [255; 4]);
    assert_color(closed.at([0.0; 2]), [0; 3]);
}

/// Four particles in a line from beyond the left of the view to beyond its right.
fn line() -> [Particle; 4] {
    [-1.2, -0.4, 0.4, 1.2].map(|x| particle([x, 0.0], 0.2))
}

/// The texture repeats along a rope by the length it covers and scrolls as its system ages.
#[test]
fn a_ropes_texture_repeats_along_it_and_scrolls() {
    let halves = Strip::painted([1, 8], |_, y| if y < 4 { RED } else { BLUE });
    let drawn = |age| {
        let mut draw = rope(|shape| {
            shape.texture_length = 0.4;
            shape.texture_scroll = 0.2;
        });
        draw.clock.age = age;
        paint(&[(&halves, &line(), draw)])
    };
    let [red, blue] = [[255, 0, 0], [0, 0, 255]];
    let start = drawn(0.0);
    let later = drawn(1.0);
    for (x, at_first, then) in [(-0.3, red, blue), (-0.1, blue, red), (0.1, red, blue)] {
        assert_color(start.at([x, 0.0]), at_first);
        assert_color(later.at([x, 0.0]), then);
    }
}

/// A rope lies flat before the camera unless its asset has it face as its particles do.
#[test]
fn a_rope_faces_the_camera_or_the_way_its_particles_do() {
    let edge_on = line().map(|knot| Particle {
        normal: [0.0, 1.0, 0.0],
        ..knot
    });
    let drawn = |orientation| {
        let draw = SpriteDraw {
            orientation,
            ..rope(|_| {})
        };
        paint(&[(&Strip::plain(WHITE), &edge_on, draw)]).at([0.0, 0.15])
    };
    assert_color(drawn(SpriteOrientation::Screen), [255; 3]);
    assert_color(drawn(SpriteOrientation::ParticleNormal), [0; 3]);
}

/// The green ring of a range is lit on its inside, on the left of the way it goes around, by the
/// far half of its texture. So are both lines of a preview, one of them with the texture mirrored.
#[test]
fn a_rope_that_lies_on_the_ground_has_the_far_edge_of_its_texture_on_its_left() {
    let halves = Strip::painted([8, 1], |x, _| if x < 4 { RED } else { BLUE });
    let flat = line().map(|knot| Particle {
        normal: [0.0, 0.0, 1.0],
        ..knot
    });
    for orientation in [SpriteOrientation::ParticleNormal, SpriteOrientation::WorldZ] {
        let draw = SpriteDraw {
            orientation,
            ..rope(|_| {})
        };
        let drawn = paint(&[(&halves, &flat, draw)]);
        assert_color(drawn.at([0.0, 0.1]), [0, 0, 255]);
        assert_color(drawn.at([0.0, -0.1]), [255, 0, 0]);
    }
}

const LEFT_HALF: [f32; 4] = [-1.0, -1.0, 0.0, 1.0];

/// A decal about the middle of the view.
fn decal(change: impl FnOnce(&mut DecalShape)) -> SpriteDraw {
    let mut shape = DecalShape::default();
    change(&mut shape);
    let mut draw = SpriteDraw {
        orientation: SpriteOrientation::WorldZ,
        ..SpriteDraw::default()
    };
    draw.look.shape = SpriteShape::Decal(shape);
    draw.look.projected = true;
    draw
}

/// Build 7029 casts what lies on the ground through all that is drawn there, up and down as far as
/// its author says, and leaves out the units that stand on it.
#[test]
fn a_decal_lies_on_the_ground_as_far_as_it_reaches_and_on_no_unit() {
    let white = Strip::plain(WHITE);
    let painted = |change: fn(&mut DecalShape)| {
        let walls = [(LEFT_HALF, -0.5), (RIGHT_HALF, -0.5)];
        let mark = [particle([0.0; 2], 0.75)];
        let mut stage = Stage::on_ground(SIDE, 1, &walls, &[(&white, &mark, decal(change))]);
        let picture = stage.paint();
        [[-0.5, 0.0], [-0.9, 0.0], [0.5, 0.0]].map(|place| picture.at(place))
    };
    let (lit, dark) = ([255; 3], [0; 3]);
    assert_eq!(painted(|_| {}), [lit, dark, dark]);
    assert_eq!(painted(|shape| shape.reach = Some([0.4, 0.4])), [dark; 3]);
    assert_eq!(
        painted(|shape| shape.reach = Some([0.6, 0.0])),
        [lit, dark, dark]
    );
}

/// The black that a Chronosphere of build 7029 lays on the ground is under its spheres of light.
#[test]
fn a_decal_lies_under_a_model_one_can_see_through() {
    let black = Strip::plain([0, 0, 0, 255]);
    let mark = [particle([0.0; 2], 0.75)];
    let shown = |layers: &[Layer<'_>]| {
        let walls = [(EVERYWHERE, -0.5), (LEFT_HALF, 0.0)];
        let made_of = |wall| wall as u32 + 1;
        let mut stage = Stage::made_of(SIDE, made_of, Vec3::Z, &walls, layers);
        stage.apply(&[fog(&[255])]);
        let picture = stage.paint();
        [[-0.5, 0.0], [0.5, 0.0]].map(|place| picture.at(place))
    };
    let draw = decal(|_| {});
    assert_eq!(shown(&[(&black, &mark, draw)]), [[255; 3], [0; 3]]);
}

/// An effect draws some of its models before its decals. The core of a Chronosphere of build 7029
/// lights up what comes after it, and the scorch of a Sun Strike is about its crater and not on it.
#[test]
fn a_decal_drawn_after_a_model_covers_its_light_but_not_one_that_hides_the_ground() {
    const LIGHT_AND_GLASS: [u32; 2] = [2, 3];
    let black = Strip::plain([0, 0, 0, 255]);
    let mark = [particle([0.0; 2], 0.75)];
    let shown = LIGHT_AND_GLASS.map(|made_of| {
        let layers = [(&black, &mark[..], decal(|_| {}))];
        let mut stage = Stage::on_ground(SIDE, 1, &[(EVERYWHERE, -0.5)], &layers);
        let [left, bottom, right, top] = EVERYWHERE;
        let pane = flat_quad(left, right, bottom, top, 0.0).map(|vertex| Vertex {
            weights: [0; 8],
            ..vertex
        });
        let pane = quad_part(made_of, &pane);
        let model = Model {
            capacity: 1,
            bones: 0,
            faces: 0,
            parts: &pane,
        };
        let key = ResidencyKey::from_tagged(b"test.mdl", b"pane");
        let (model, _) = stage.renderer.admit_model(key, &model).unwrap();
        stage.renderer.lay_under_decals(key);
        stage.renderer.prepare().unwrap();
        let pane = InstanceId {
            model,
            slot: 0,
            generation: 1,
        };
        let standing = Instance {
            from: Transform::IDENTITY,
            to: Transform::IDENTITY,
            radius: 2,
            tint: [1.0; 4],
            cut: None,
        };
        stage.apply(&[fog(&[255]), Delta::Spawn(pane, standing, &[])]);
        stage.paint().at([0.0, 0.0])
    });
    assert_eq!(shown, [[0; 3], [255; 3]]);
}

/// How bright ground that is white right of its middle is left and right of that, seen through a card
/// with this texture.
fn seen_through(texture: [u8; 4], bend: f32) -> [u8; 3] {
    let walls = [(RIGHT_HALF, -0.5)];
    let mark = [particle([0.0; 2], 0.75)];
    let mut draw = SpriteDraw::default();
    draw.look.bend = Some(bend);
    let (white, normal) = (Strip::plain(WHITE), Strip::plain(texture));
    let layers = [
        (&white, &mark[..], decal(|_| {})),
        (&normal, &mark[..], draw),
    ];
    let picture = Stage::on_ground(SIDE, 1, &walls, &layers).paint();
    [-0.3, -0.1, 0.3].map(|x| picture.at([x, 0.0])[0])
}

/// What only bends the view, such as the air around a Chronosphere, shows what is behind it, from
/// as far to a side as its author says and as the normal of its texture leans.
#[test]
fn a_card_that_bends_the_view_shows_what_is_beside_it() {
    /// Leans all the way to the left.
    const NORMAL: [u8; 4] = [0, 128, 255, 255];
    let seen = |bend| seen_through(NORMAL, bend);
    assert_eq!(seen(0.0), [0, 0, 255]);
    // From a tenth of the picture further to the right.
    assert_eq!(seen(0.1), [0, 255, 255]);
}

/// The lights in a Chronosphere are seen through the air that ripples over them, which once hid them.
#[test]
fn a_card_that_bends_the_view_shows_the_cards_drawn_before_it() {
    const FLAT: [u8; 4] = [128, 128, 255, 255];
    let (white, normal) = (Strip::plain(WHITE), Strip::plain(FLAT));
    let mark = [particle([0.0; 2], 0.75)];
    let mut ripple = SpriteDraw::default();
    ripple.look.bend = Some(0.0);
    let light = SpriteDraw::default();
    let seen = |layers: &[Layer<'_>]| {
        let walls = [(EVERYWHERE, -0.5)];
        Stage::on_ground(SIDE, 1, &walls, layers)
            .paint()
            .at([0.0, 0.0])
    };
    let (light, ripple) = ((&white, &mark[..], light), (&normal, &mark[..], ripple));
    assert_eq!(seen(&[ripple]), [0; 3]);
    assert_eq!(seen(&[light, ripple]), [255; 3]);
}

/// Whoever is under a Decrepify of build 7029 shines more than white can, and the green card before
/// them makes them green all the same.
#[test]
fn a_card_that_bends_the_view_tints_what_is_brighter_than_white() {
    const FLAT: [u8; 4] = [128, 128, 255, 255];
    let (white, normal) = (Strip::plain(WHITE), Strip::plain(FLAT));
    let mark = particle([0.0; 2], 0.75);
    let light = SpriteDraw {
        blend: Blend::Additive,
        ..SpriteDraw::default()
    };
    let mut tinted = SpriteDraw::default();
    tinted.look.bend = Some(0.0);
    tinted.look.color_scale = [0.25, 0.5, 0.25];
    let seen = |lights: &[Particle]| {
        let layers = [(&white, lights, light), (&normal, &[mark][..], tinted)];
        Stage::on_ground(SIDE, 1, &[(EVERYWHERE, -0.5)], &layers)
            .paint()
            .at([0.0, 0.0])
    };
    let as_white = seen(&[mark]);
    let [red, green, _] = as_white;
    assert!(red < green, "{red} and {green}");
    assert!(green < 255, "{green}");
    assert_eq!(seen(&[mark; 4]), as_white);
}

/// The shell of a mine's blast wears away until nothing is as opaque as its particle asks for.
#[test]
fn what_is_less_opaque_than_an_effect_asks_for_is_not_there() {
    let shown = |cut| {
        let mut stage = Stage::made_of(SIDE, |_| 2, Vec3::Z, &[(EVERYWHERE, -0.5)], &[]);
        let half_there = Instance {
            from: Transform::IDENTITY,
            to: Transform::IDENTITY,
            radius: 2,
            tint: [1.0, 1.0, 1.0, 0.5],
            cut,
        };
        stage.apply(&[fog(&[255])]);
        stage.change_walls(|wall| Delta::Keyframe(wall, half_there));
        stage.paint().at([0.0, 0.0])
    };
    let [there, gone] = [Some(0.4), Some(0.6)].map(shown);
    assert_eq!(there, shown(None));
    assert_ne!(there, gone);
    assert_eq!(gone, [0; 3]);
}

/// Some fade where the ground is steep. Build 7029 reads that off the normals it lights the ground
/// by, so what is rounded off by them alone is not steep: the rim of the round stone has the black
/// of a Chronosphere on it too.
#[test]
fn a_decal_fades_by_how_far_up_the_normals_of_the_ground_point() {
    let white = Strip::plain(WHITE);
    let shown = |upright: f32, slope| {
        let mark = [particle([0.0; 2], 0.75)];
        let draw = decal(|shape| shape.slope = Some(slope));
        let normal = Vec3::new((1.0 - upright * upright).sqrt(), 0.0, upright);
        let walls = [(EVERYWHERE, -0.5)];
        let layers = [(&white, &mark[..], draw)];
        let mut stage = Stage::made_of(SIDE, |_| 1, normal, &walls, &layers);
        stage.paint().at([0.0; 2])
    };
    let faint = |alpha| {
        let card = [shaded([1.0; 3], alpha)];
        paint(&[(&white, &card, SpriteDraw::default())]).at([0.0; 2])
    };
    // The black decal of a Chronosphere is gone at 0.3 and whole at 0.4.
    let stock = [0.3, 0.4];
    assert_color(shown(1.0, stock), faint(1.0));
    assert_color(shown(0.5, stock), faint(1.0));
    assert_color(shown(0.35, stock), faint(0.5));
    assert_color(shown(0.2, stock), faint(0.0));
    assert_color(shown(1.0, [0.5, 1.5]), faint(0.5));
}

/// Of a pulse that runs over the ground only the faint edge of its texture is there to see. It gets
/// fainter still the less faint the texture is, and past its range there is nothing.
#[test]
fn a_decal_may_show_only_the_rim_of_its_texture() {
    let shown = |opacity: u8, rim| {
        let mark = [particle([0.0; 2], 0.75)];
        let draw = decal(|shape| shape.rim = rim);
        let walls = [(EVERYWHERE, -0.5)];
        let texture = Strip::plain([255, 255, 255, opacity]);
        let mut stage = Stage::on_ground(SIDE, 1, &walls, &[(&texture, &mark, draw)]);
        stage.paint().at([0.0; 2])
    };
    let faint = |alpha| {
        let card = [shaded([1.0; 3], alpha)];
        paint(&[(&Strip::plain(WHITE), &card, SpriteDraw::default())]).at([0.0; 2])
    };
    let opacity = 0.2;
    assert_color(shown(51, None), faint(opacity));
    assert_color(shown(51, Some([0.4, 0.5])), faint(opacity * 0.75));
    assert_color(shown(51, Some([0.4, 0.0])), faint(opacity * 0.5));
    assert_color(shown(153, Some([0.4, 0.5])), [0; 3]);
}

/// What a decal with a rim, half of it left at its end, shows of a texture this opaque where its
/// particle's second sequence number is 0.6 and the rim reaches 0.4 from there.
fn rimmed(opacity: u8, keeps_opaque: bool) -> [u8; 3] {
    let mark = [Particle {
        second_sequence: 0.6,
        ..particle([0.0; 2], 0.75)
    }];
    let draw = decal(|shape| {
        shape.rim = Some([0.4, 0.5]);
        shape.keeps_opaque = keeps_opaque;
    });
    let walls = [(EVERYWHERE, -0.5)];
    let texture = Strip::plain([255, 255, 255, opacity]);
    let mut stage = Stage::on_ground(SIDE, 1, &walls, &[(&texture, &mark, draw)]);
    stage.paint().at([0.0; 2])
}

fn faint(alpha: f32) -> [u8; 3] {
    let card = [shaded([1.0; 3], alpha)];
    paint(&[(&Strip::plain(WHITE), &card, SpriteDraw::default())]).at([0.0; 2])
}

/// Build 7029 hands a decal the second sequence number of its particle as the opacity that shows
/// most. What burns a crater moves it over the texture.
#[test]
fn a_rim_is_where_the_texture_is_as_opaque_as_its_particle_tells() {
    assert_color(rimmed(153, false), faint(0.6));
    assert_color(rimmed(102, false), faint(0.4 * 0.75));
    assert_color(rimmed(204, false), faint(0.8 * 0.75));
    assert_color(rimmed(26, false), [0; 3]);
}

#[test]
fn a_rim_that_keeps_what_is_opaque_takes_away_only_what_is_less_so() {
    assert_color(rimmed(102, true), faint(0.4 * 0.75));
    assert_color(rimmed(204, true), faint(0.8));
    assert_color(rimmed(26, true), [0; 3]);
}

/// A projected material that scales what is behind it does so by light: twice the light of its
/// texture and its particle, or not at all where it is not.
#[test]
fn a_projected_material_scales_what_is_behind_it_by_twice_its_light() {
    let texture = Strip::plain([188, 255, 0, 255]);
    let [r, g, b] = [0.503, 1.0, 0.0];
    let white = Strip::plain(WHITE);
    let scaled = |alpha: f32| {
        let mut draw = SpriteDraw {
            blend: Blend::Mod2x,
            ..SpriteDraw::default()
        };
        draw.look.projected = true;
        let ground = [shaded(GROUND, 1.0)];
        let over = [shaded([0.8, 0.5, 1.0], alpha)];
        let layers: [Layer<'_>; 2] = [
            (&white, &ground, SpriteDraw::default()),
            (&texture, &over, draw),
        ];
        paint(&layers).at([0.0; 2])
    };
    let light = [r * 0.8, g * 0.5, b];
    for alpha in [0.0, 0.5, 1.0] {
        let [r, g, b] = std::array::from_fn(|channel| {
            GROUND[channel] * 2.0 * (0.5 + (light[channel] - 0.5) * alpha)
        });
        assert_near(scaled(alpha), paint_plain([r, g, b, 1.0]), alpha);
    }
}
