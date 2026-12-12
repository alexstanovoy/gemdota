#![cfg(all(feature = "snapshot", not(target_arch = "wasm32")))]

#[path = "support/gpu.rs"]
mod gpu;

use gemdota2_render::*;
use std::num::NonZeroU32;

const UNIT: i32 = 65536;
const IDENTITY: [[f32;4];4] = [
    [1.,0.,0.,0.],[0.,1.,0.,0.],[0.,0.,1.,0.],[0.,0.,0.,1.],
];

fn camera() -> View {
    View {
        view_projection: IDENTITY, light_projection: IDENTITY, sample: Sample::START,
        eye: [0,0,2*UNIT], light_direction: [0.,0.,1.], sun: [1.;3], ambient: [0.;3],
        fog_bounds: [-1.,-1.,2.,2.], fog_light: 0., exposure: 1.,
    }
}

fn vertex([x,y]: [i32;2]) -> Vertex {
    Vertex {
        position: [x*UNIT,y*UNIT,UNIT/2], normal: [0.,0.,1.],
        tangent: [1.,0.,0.,1.], uv: [0.5;2], joints: [0;8], weights: [4096;8],
        blend: [1.,0.,0.,0.],
    }
}

fn id(slot: u32, generation: u32) -> InstanceId {
    InstanceId { model: ModelId(0),slot,generation: NonZeroU32::new(generation).unwrap() }
}

fn instance(x: i32) -> Instance {
    let pose = Transform { origin:[x*UNIT,0,0], ..Transform::IDENTITY };
    Instance { from: pose, to: pose, radius: 2, tint: [1.;4] }
}

fn fog(value: &'static [u8]) -> Delta<'static> {
    Delta::Fog { origin: [0,0], size: [1,1], visibility: value }
}

fn apply(renderer: &mut Renderer, sequence: u64, changes: &[Delta<'_>]) -> Result<(),Error> {
    renderer.apply(Batch {epoch:Epoch(10),sequence,changes})
}

#[test]
fn ordered_compaction_depth_skin_fog_and_transactional_slot_reuse() {
    let (device, queue) = pollster::block_on(gpu::device());
    let config = gpu::config([17,9], Batching::Indirect);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let page = Page { size: [1,1],display:[1,1], layers: 2, mips: 1, format: wgpu::TextureFormat::Rgba8UnormSrgb, data: &[0,255,0,255,255,0,0,255] };
    let mat = Material { casts_shadow: true, ..Material::unlit(Image {page: PageId(0), layer:1}) };
    let vertices = [[-1,-1],[1,-1],[1,1],[-1,1]].map(vertex);
    let parts = [Part {vertices:&vertices,indices:&[0,1,2,0,2,3],material:MaterialId(0),near:0,far:None}];
    let models = [Model {capacity:130,bones:1,parts:&parts}];
    let scene = Scene {epoch:Epoch(10),pages:&[page],materials:&[mat],models:&models,overlay:None,fog_size:[1,1]};
    let mut renderer = Renderer::new(&device,&queue,config,&scene).unwrap();
    let capture = |renderer: &mut Renderer, view| {
        let stats = renderer.draw(view,&target).unwrap();
        let snapshot = pollster::block_on(renderer.snapshot(&output)).unwrap();
        (stats, snapshot)
    };
    let (_,empty) = capture(&mut renderer,camera());
    assert_eq!(empty.color, vec![0;17*9*4]);
    assert_eq!(empty.depth, vec![1_f32.to_bits();17*9]);
    let live = [id(0,1),id(63,1),id(64,1),id(129,1)];
    let mut updates = live.map(|id| Delta::Spawn(id,instance(0),&[Bone::IDENTITY])).to_vec();
    updates.push(Delta::Spawn(id(121,1), instance(8), &[Bone::IDENTITY]));
    updates.push(fog(&[255]));
    apply(&mut renderer,0,&updates).unwrap();
    let (_,lit) = capture(&mut renderer,camera());
    assert_eq!(lit.draws.len(),2);
    assert_eq!(lit.draws[0].visible,[[0,0],[63,0],[64,0],[129,0]]);
    assert_eq!(lit.draws[1].visible,lit.draws[0].visible);
    assert_eq!(lit.color,[255,0,0,255].repeat(17*9));
    assert_eq!(lit.depth,vec![0.5_f32.to_bits();17*9]);
    let next = id(0,2);
    let invalid = [fog(&[0]),Delta::Despawn(live[0]),Delta::Spawn(next,instance(0),&[Bone::IDENTITY]),Delta::Despawn(live[0])];
    assert_eq!(apply(&mut renderer,1,&invalid), Err(Error::Instance(live[0])));
    let (idle,same) = capture(&mut renderer,camera());
    assert_eq!(same,lit);
    assert_eq!((idle.uploaded_bytes,idle.compute_dispatches),(0,0));
    let mut bone = Bone::IDENTITY;
    bone.0[2][3] = -UNIT/4;
    apply(&mut renderer,1,&[Delta::Despawn(live[0]),Delta::Spawn(next,instance(0),&[bone]),fog(&[0])]).unwrap();
    let (_,dark) = capture(&mut renderer,camera());
    assert_eq!(dark.depth,vec![0.25_f32.to_bits();17*9]);
    assert_eq!(dark.color,[0,0,0,255].repeat(17*9));
    assert_eq!(apply(&mut renderer,2,&[Delta::Despawn(live[0])]),Err(Error::Instance(live[0])));
    apply(&mut renderer,2,&[fog(&[255]),Delta::Palette(next,&[Bone::IDENTITY])]).unwrap();
    let (_,reused) = capture(&mut renderer,camera());
    assert_eq!(reused,lit);
    let mut direct = Renderer::new(&device,&queue,Config { batching: Batching::Direct, ..config },&scene).unwrap();
    apply(&mut direct,0,&updates).unwrap();
    assert_eq!(capture(&mut direct,camera()).1,lit);
}

#[test]
fn retained_overlay_respects_half_open_clip_order_and_partial_replacement() {
    let (device,queue) = pollster::block_on(gpu::device());
    let config = gpu::config([8,4],Batching::Indirect);
    let output = gpu::output(&device,config);
    let target = output.create_view(&Default::default());
    let page = Page {size:[1,1],display:[1,1],layers:2,mips:1,
        format:wgpu::TextureFormat::Rgba8UnormSrgb,data:&[255,255,255,255,0,0,255,255]};
    let overlay = Overlay {atlas:PageId(0),capacity:3};
    let scene = Scene {epoch:Epoch(10),pages:&[page],materials:&[],models:&[],fog_size:[1,1],overlay:Some(overlay)};
    let mut renderer = Renderer::new(&device,&queue,config,&scene).unwrap();
    let quad = Quad {
        corners: [[0,0],[512,0],[512,256],[0,256]],
        clip:[0,0,512,256], uv:[0.,0.,1.,1.], tint:[1.,0.,0.,1.], layer:0, mask:false,
    };
    let blue = Quad {clip:[128,64,384,192], layer:1,tint:[1.;4],..quad};
    let green = Quad {clip:[320,0,448,256], mask:true, tint:[0.,1.,0.,1.],..quad};
    let capture = |renderer:&mut Renderer| {
        let stats = renderer.draw(camera(),&target).unwrap();
        let image = pollster::block_on(renderer.snapshot(&output)).unwrap();
        (stats,image.color)
    };
    apply(&mut renderer,0,&[Delta::Quads {first:QuadIndex(0),items:&[quad,blue,green]}]).unwrap();
    let (first,image) = capture(&mut renderer);
    assert_eq!(first.draws,2);
    let red=[255,0,0,255];
    let expected = (0..32).flat_map(|i| match (i%8,i/8) {
        (5..=6,_) => [0,255,0,255],
        (2..=4,1..=2) => [0,0,255,255],
        _ => red,
    }).collect::<Vec<_>>();
    assert_eq!(image,expected);
    assert_eq!(apply(&mut renderer,1,&[Delta::TruncateQuads(1), Delta::Quads {first:QuadIndex(2),items:&[green]}]),Err(Error::Invalid("quad range")));
    let (idle,unchanged) = capture(&mut renderer);
    assert_eq!(idle.uploaded_bytes,0);
    assert_eq!(unchanged,expected);
    apply(&mut renderer,1,&[Delta::TruncateQuads(2), Delta::Quads {first:QuadIndex(1),items:&[quad]}]).unwrap();
    let (changed,last) = capture(&mut renderer);
    assert_eq!(changed.uploaded_bytes,96);
    assert_eq!(last,red.repeat(32));
    apply(&mut renderer,2,&[Delta::TruncateQuads(0)]).unwrap();
    assert_eq!(capture(&mut renderer).1,vec![0;128]);
}
