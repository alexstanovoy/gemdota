#![cfg(all(feature = "snapshot", not(target_arch = "wasm32")))]

#[path = "support/gpu.rs"]
mod gpu;
#[path = "support/stock.rs"]
pub mod stock;

use gemdota2_render::{Batching, Renderer, Sample, GameMicros, snapshot::Snapshot};
use stock::{Stock, publish, view};

fn capture(stock:&Stock, device:&wgpu::Device, queue:&wgpu::Queue, mode:Batching, float:bool, reuse:bool) -> Snapshot {
    let config = gpu::config([960,540],mode);
    let mut renderer = stock.scene(1,|scene| if float {
        Renderer::new_float(device,queue,config,scene)
    } else { Renderer::new(device,queue,config,scene) }).unwrap();
    let output = gpu::output(device,config);
    let target = output.create_view(&Default::default());
    publish(&mut renderer,0,&stock.changes(1,0));
    if reuse { renderer.draw(view(1,Sample::END),&target).unwrap(); }
    publish(&mut renderer,1,&stock.changes(1,1));
    let sample = Sample::at(GameMicros(0),GameMicros(-1),GameMicros(1)).unwrap();
    let frame = view(1,sample);
    let stats = renderer.draw(frame,&target).unwrap();
    assert_eq!(stats.draws,11);
    let snapshot = pollster::block_on(renderer.snapshot(&output)).unwrap();
    let counts = [2242,4788,3796,3478,3090];
    for (i,draw) in snapshot.draws.iter().enumerate() {
        let index = i%5;
        assert_eq!(draw.index_count,counts[index]*3);
        assert_eq!(draw.shadow,i<5);
        assert_eq!(draw.first_instance,0);
        assert_eq!(draw.visible,[[index as u32,index as u32]]);
    }
    for column in 0..5 {
        let start = column*192;
        assert!(snapshot.depth.chunks_exact(960).any(|row| row[start..start+192].iter().any(|&z| z < 1_f32.to_bits())), "empty column {column}");
    }
    let again = renderer.draw(frame,&target).unwrap();
    assert_eq!(again.uploaded_bytes,0);
    let repeated = pollster::block_on(renderer.snapshot(&output)).unwrap();
    assert!(repeated==snapshot,"reused image or scene differs");
    snapshot
}

#[test]
fn declared_lod_zero_poses_repeat_on_fresh_device_and_match_direct_draws() {
    let stock = Stock::load();
    let (device,queue) = pollster::block_on(gpu::device());
    let fixed = capture(&stock,&device,&queue,Batching::Indirect,false,true);
    let direct = capture(&stock,&device,&queue,Batching::Direct,false,false);
    assert!(direct==fixed,"direct vs indirect");
    let fast = capture(&stock,&device,&queue,Batching::Indirect,true,true);
    let differences: u64 = fixed.color.iter().zip(&fast.color).map(|(x,y)| u64::from(x.abs_diff(*y))).sum();
    eprintln!("mean absolute channel difference {}",differences as f64 / fixed.color.len() as f64);
    assert!(differences < fixed.color.len() as u64, "mean deviation over one RGBA8 level");
    let (other,other_queue) = pollster::block_on(gpu::device());
    let fresh = capture(&stock,&other,&other_queue,Batching::Indirect,false,false);
    assert!(fresh==fixed,"fresh device vs reused");
    if let Some(path) = std::env::var_os("RENDER_CAPTURE") {
        let mut encoder = png::Encoder::new(std::fs::File::create(path).unwrap(),960,540);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.write_header().unwrap().write_image_data(&fixed.color).unwrap();
    }
}
