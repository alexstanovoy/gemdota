//! World-only comparisons. No actor script, UI or material parameters are
//! reconstructed from image values. An unbound capture is diagnostic only.
use super::*;
use serde_json::{Value, json};
use std::{fs, path::Path};

struct Cut {
    id: String,
    frame: String,
    size: [u32; 2],
    metadata: Value,
    identity: Value,
    view: View,
}

fn read(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn cuts(world: &DotaEnvironment, exposure: f32) -> Vec<Cut> {
    let mut cuts = Vec::new();
    let root = PathBuf::from(env::var_os("GEMDOTA_GOLDENS").unwrap());
    for entry in fs::read_dir(root).unwrap() {
        let dir = entry.unwrap().path();
        if !dir.join("scenario.json").is_file() {
            continue;
        }
        let scene = read(&dir.join("scenario.json"));
        if scene["map"] != "dota"
            || scene["hud"] != false
            || !scene["actors"].as_array().is_some_and(Vec::is_empty)
            || scene["setup"].as_array().is_some_and(|s| !s.is_empty())
        {
            continue;
        }
        let id = dir.file_name().unwrap().to_str().unwrap().to_string();
        let provenance = read(&dir.join("golden.json"));
        assert_eq!(provenance["client_build"], 6997);
        assert_eq!(provenance["scenario"], scene["id"]);
        let meta = read(&dir.join("dota/metadata.json"));
        for file in fs::read_dir(dir.join("dota")).unwrap() {
            let path = file.unwrap().path();
            let frame = path.file_stem().unwrap().to_str().unwrap();
            if !frame.starts_with("frame_") || path.extension().is_none_or(|x| x != "png") {
                continue;
            }
            let metadata = read(&path.with_extension("json"));
            assert_eq!(metadata["scenario"], scene["id"]);
            assert_eq!(metadata["physical_size"], meta["size"]);
            let size = serde_json::from_value(metadata["physical_size"].clone()).unwrap();
            let view = camera_from_frame(&metadata, world, exposure);
            cuts.push(Cut {
                id: id.clone(),
                frame: frame.to_owned(),
                size,
                view,
                metadata,
                identity: provenance["identity"].clone(),
            });
        }
    }
    cuts.sort_by(|a, b| (&a.id, &a.frame).cmp(&(&b.id, &b.frame)));
    assert!(!cuts.is_empty());
    cuts
}

pub fn run(out: &Path) {
    fs::create_dir(out).expect("use a fresh private output directory");
    let root = PathBuf::from(env::var_os("DOTA_DIR").unwrap());
    let install = Install::open(&root)
        .unwrap()
        .with_core(root.parent().unwrap().join("core"))
        .unwrap()
        .overlay("maps/dota.vpk")
        .unwrap();
    let world = install.world("maps/dota/world.vwrld_c").unwrap();
    let (lighting, exposure) = environment(&root);
    let shots = cuts(&lighting, exposure);
    let mut groups: Vec<Vec<&Cut>> = Vec::new();
    for shot in &shots {
        if let Some(group) = groups.iter_mut().find(|g| {
            g[0].view.view_projection == shot.view.view_projection && g[0].size == shot.size
        }) {
            group.push(shot);
        } else {
            groups.push(vec![shot]);
        }
    }
    let (device, queue) = pollster::block_on(crate::gpu::device());
    let mut result = Vec::new();
    for group in groups {
        let first = group[0];
        let map = map_geometry(&install, &world, &[first.view]);
        let fixture = assemble(&install, &lighting, map, Vec::new(), vec![first.view]);
        let config = crate::gpu::config(first.size, Batching::Indirect);
        let output = crate::gpu::output(&device, config);
        let attachment = output.create_view(&Default::default());
        let mut renderer = fixture
            .build_size(&device, &queue, config.format, false, first.size)
            .unwrap();
        for shot in group {
            let capture = |r: &mut Renderer| {
                r.draw_at(shot.view, GameTime::from_micros(0), &attachment)
                    .unwrap();
                pollster::block_on(r.snapshot(&output)).unwrap()
            };
            let image = capture(&mut renderer);
            assert!(
                image == capture(&mut renderer),
                "non-repeatable {}",
                shot.id
            );
            let filename = format!("{}-{}.png", shot.id, shot.frame);
            let file = fs::File::create_new(out.join(&filename)).unwrap();
            let [width, height] = shot.size;
            let mut encoder = png::Encoder::new(file, width, height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&image.color)
                .unwrap();
            println!("{} {} {:?}", shot.id, shot.frame, shot.size);
            result.push(json!({"scene":shot.id,"image":filename,"frame":shot.frame,"tick":shot.metadata["tick"],
                "identity":shot.identity,"size":shot.size,"camera":shot.metadata["camera"]}));
        }
    }
    fs::write(
        out.join("index.json"),
        serde_json::to_vec_pretty(&result).unwrap(),
    )
    .unwrap();
}
