//! WGSL owns storage records and bindings. Keep the supported types deliberately
//! small. Offset and stride assertions reject any implicit Rust/WGSL padding.
use naga::valid::{Capabilities, ModuleInfo, ValidationFlags, Validator};
use naga::{AddressSpace, Handle, ImageClass, Module, ScalarKind, Type, TypeInner};
use std::{env, fmt::Write, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=src/shaders");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let shared = fs::read_to_string("src/shaders/types.wgsl").unwrap();
    let mut code = String::new();
    let module = parse(&shared);
    constants(&mut code, &module);
    records(&mut code, &module);
    for name in [
        "Cull",
        "Surface",
        "Terrain",
        "Sky",
        "Water",
        "Atmosphere",
        "Bloom",
        "Post",
        "Overlay",
        "Probe",
        "Motion",
        "Gauge",
        "Sprite",
        "Blur",
        "PortraitBg",
        "Status",
        "WearableMerge",
    ] {
        if name == "Probe" && !cfg!(feature = "snapshot") {
            continue;
        }
        let file = name.to_lowercase();
        let mut source = shared.clone();
        source.push_str(&fs::read_to_string(format!("src/shaders/{file}.wgsl")).unwrap());
        if matches!(name, "Surface" | "Probe") {
            source.push_str(&fs::read_to_string("src/shaders/skin.wgsl").unwrap());
        }
        let module = parse(&source);
        let info = Validator::new(ValidationFlags::all(), Capabilities::empty())
            .validate(&module)
            .unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
        bindings(&mut code, name, &module, &info);
        fs::write(out.join(format!("{file}.wgsl")), source).unwrap();
    }
    // Validate the external pose program and emit it from the same IR on
    // native and WebGPU. Naga and Tint differ on implicit operator precedence.
    // Cargo resolves build dependencies separately from the target graph.
    // Verify the actual program selected for this host-side compilation.
    let source = gemdota2_anim::gpu::SHADER;
    let exact = cfg!(feature = "deterministic-render");
    assert!(
        source.starts_with(&format!("const EXACT:bool={exact};")),
        "animation shader mode disagrees with the renderer"
    );
    let mut module = parse(source);
    for (_, function) in module.functions.iter_mut() {
        simplify_loop_tails(&mut function.body, false);
    }
    let info = Validator::new(ValidationFlags::all(), Capabilities::empty())
        .validate(&module)
        .unwrap_or_else(|error| panic!("{}", error.emit_to_string(source)));
    bindings(&mut code, "Animation", &module, &info);
    let canonical =
        naga::back::wgsl::write_string(&module, &info, naga::back::wgsl::WriterFlags::empty())
            .expect("emit animation WGSL");
    fs::write(out.join("animation.wgsl"), canonical).unwrap();
    fs::write(out.join("bindings.rs"), code).unwrap();
}

// Tint tracks non-uniform exits through later loop iterations. An explicit
// continue at the very end of a loop body does exactly what falling through
// does, including the continuing block. Keep all real early exits intact.
fn simplify_loop_tails(block: &mut naga::Block, at_tail: bool) {
    use naga::Statement;
    let last = block.len().saturating_sub(1);
    if at_tail && matches!(block.last(), Some(Statement::Continue)) {
        block.cull(last..);
    }
    for (i, s) in block.iter_mut().enumerate() {
        let tail = at_tail && i == last;
        match s {
            Statement::Loop { body, .. } => simplify_loop_tails(body, true),
            Statement::Block(inner) => simplify_loop_tails(inner, tail),
            Statement::If { accept, reject, .. } => {
                simplify_loop_tails(accept, tail);
                simplify_loop_tails(reject, tail);
            }
            _ => {}
        }
    }
}

fn parse(source: &str) -> Module {
    naga::front::wgsl::parse_str(source)
        .unwrap_or_else(|error| panic!("{}", error.emit_to_string(source)))
}

fn field_type(module: &Module, ty: Handle<Type>) -> String {
    let scalar = |s: naga::Scalar| {
        assert_eq!(s.width, 4);
        match s.kind {
            ScalarKind::Float => "f32",
            ScalarKind::Uint => "u32",
            ScalarKind::Sint => "i32",
            _ => panic!("unsupported scalar {s:?}"),
        }
    };
    match module.types[ty].inner {
        TypeInner::Scalar(s) => scalar(s).into(),
        TypeInner::Vector { size, scalar: s } => format!("[{};{}]", scalar(s), u8::from(size)),
        TypeInner::Matrix {
            columns,
            rows,
            scalar: s,
        } => format!("[[{};{}];{}]", scalar(s), u8::from(rows), u8::from(columns)),
        TypeInner::Array {
            base,
            size: naga::ArraySize::Constant(n),
            ..
        } => format!("[{};{n}]", field_type(module, base)),
        _ => panic!("unsupported field {:?}", module.types[ty]),
    }
}

/// The numbers the fields of a record are made of, by their names in the shader.
fn constants(code: &mut String, module: &Module) {
    for (_, constant) in module.constants.iter() {
        let name = constant.name.as_ref().unwrap();
        let value = &module.global_expressions[constant.init];
        let naga::Expression::Literal(naga::Literal::U32(value)) = value else {
            panic!("unsupported constant {name}: {value:?}");
        };
        writeln!(code, "pub const {name}: u32 = {value};").unwrap();
    }
}

fn records(code: &mut String, module: &Module) {
    for (_, ty) in module.types.iter() {
        let TypeInner::Struct { members, span } = &ty.inner else {
            continue;
        };
        let name = ty.name.as_ref().unwrap();
        writeln!(code, "#[repr(C)] #[derive(Clone, Copy, Debug, PartialEq, Default, bytemuck::Zeroable, bytemuck::Pod)] pub struct {name} {{").unwrap();
        for m in members {
            writeln!(
                code,
                "pub {}: {},",
                m.name.as_ref().unwrap(),
                field_type(module, m.ty)
            )
            .unwrap();
        }
        writeln!(
            code,
            "}} const _: () = {{ assert!(size_of::<{name}>() == {span});"
        )
        .unwrap();
        for m in members {
            writeln!(
                code,
                "assert!(std::mem::offset_of!({name}, {}) == {});",
                m.name.as_ref().unwrap(),
                m.offset
            )
            .unwrap();
        }
        writeln!(code, "}};").unwrap();
    }
}

/// The bindings of which every draw reads its own part, at an offset it picks: shader and variable.
const PER_DRAW: [(&str, &str); 2] = [("Gauge", "style"), ("Sprite", "style")];

fn resource(space: AddressSpace, ty: &TypeInner) -> (&'static str, String) {
    match ty {
        TypeInner::Image {
            dim,
            arrayed,
            class,
        } => {
            let view_dim = match (dim, *arrayed) {
                (naga::ImageDimension::D2, false) => "D2",
                (naga::ImageDimension::D2, true) => "D2Array",
                (naga::ImageDimension::D3, false) => "D3",
                (naga::ImageDimension::Cube, false) => "Cube",
                _ => panic!("unsupported texture dimension ({dim:?}, arrayed={arrayed})"),
            };
            let sample = match class {
                ImageClass::Depth { .. } => "Depth",
                ImageClass::Sampled {
                    kind: ScalarKind::Float,
                    ..
                } => "Float { filterable: true }",
                _ => panic!("unsupported texture {class:?}"),
            };
            (
                "TextureView",
                format!(
                    "Texture {{ sample_type: wgpu::TextureSampleType::{sample}, view_dimension: wgpu::TextureViewDimension::{view_dim}, multisampled: false }}"
                ),
            )
        }
        TypeInner::Sampler { comparison } => {
            let kind = if *comparison {
                "Comparison"
            } else {
                "Filtering"
            };
            (
                "Sampler",
                format!("Sampler(wgpu::SamplerBindingType::{kind})"),
            )
        }
        _ => {
            let kind = match space {
                AddressSpace::Uniform => "Uniform".into(),
                AddressSpace::Storage { access } => format!(
                    "Storage {{ read_only: {} }}",
                    !access.contains(naga::StorageAccess::STORE)
                ),
                _ => panic!("unsupported binding {space:?}"),
            };
            (
                "Buffer",
                format!(
                    "Buffer {{ ty: wgpu::BufferBindingType::{kind}, has_dynamic_offset: false, min_binding_size: None }}"
                ),
            )
        }
    }
}

fn bindings(code: &mut String, shader: &str, module: &Module, info: &ModuleInfo) {
    let mut groups = std::collections::BTreeMap::new();
    for (h, var) in module.global_variables.iter() {
        let Some(b) = var.binding else { continue };
        let name = var.name.as_ref().unwrap();
        let stages: std::collections::BTreeSet<_> = module
            .entry_points
            .iter()
            .enumerate()
            .filter(|(i, _)| !info.get_entry_point(*i)[h].is_empty())
            .map(|(_, ep)| match ep.stage {
                naga::ShaderStage::Vertex => "wgpu::ShaderStages::VERTEX",
                naga::ShaderStage::Fragment => "wgpu::ShaderStages::FRAGMENT",
                naga::ShaderStage::Compute => "wgpu::ShaderStages::COMPUTE",
                _ => panic!("unsupported stage in {shader}"),
            })
            .collect();
        let (mut kind, mut binding) = resource(var.space, &module.types[var.ty].inner);
        if PER_DRAW.contains(&(shader, name.as_str())) {
            kind = "BufferBinding";
            binding = binding.replace("has_dynamic_offset: false", "has_dynamic_offset: true");
        }
        let usage = if kind == "Buffer" {
            format!("self.{name}.as_entire_binding()")
        } else if kind == "BufferBinding" {
            format!("wgpu::BindingResource::Buffer(self.{name}.clone())")
        } else {
            format!("wgpu::BindingResource::{kind}(self.{name})")
        };
        let (fields, layout, entries): &mut (String, String, String) =
            groups.entry(b.group).or_default();
        let field = if kind == "BufferBinding" {
            "wgpu::BufferBinding<'a>".to_owned()
        } else {
            format!("&'a wgpu::{kind}")
        };
        writeln!(fields, "pub {name}: {field},").unwrap();
        writeln!(layout, "wgpu::BindGroupLayoutEntry {{ binding: {}, visibility: {}, ty: wgpu::BindingType::{binding}, count: None }},", b.binding, stages.into_iter().collect::<Vec<_>>().join(" | ")).unwrap();
        writeln!(
            entries,
            "wgpu::BindGroupEntry {{ binding: {}, resource: {usage} }},",
            b.binding
        )
        .unwrap();
    }
    for (group, (fields, layout, entries)) in groups {
        writeln!(code, "
        pub struct {shader}{group}<'a> {{ {fields} }}
        impl {shader}{group}<'_> {{
            pub fn layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {{
                device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {{
                    label: Some(\"{shader}{group}\"), entries: &[{layout}]
                }})
            }}
            pub fn bind(&self, device: &wgpu::Device, layout: &wgpu::BindGroupLayout) -> wgpu::BindGroup {{
                device.create_bind_group(&wgpu::BindGroupDescriptor {{
                    label: Some(\"{shader}{group}\"), layout, entries: &[{entries}]
                }})
            }}
        }}").unwrap();
    }
}
