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
    records(&mut code, &parse(&shared));
    for name in [
        "Cull", "Surface", "Post", "Overlay", "Probe", "Motion", "Sprite",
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
    fs::write(out.join("bindings.rs"), code).unwrap();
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

fn resource(space: AddressSpace, ty: &TypeInner) -> (&'static str, String) {
    match ty {
        TypeInner::Image { arrayed, class, .. } => {
            let dim = if *arrayed { "D2Array" } else { "D2" };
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
                    "Texture {{ sample_type: wgpu::TextureSampleType::{sample}, view_dimension: wgpu::TextureViewDimension::{dim}, multisampled: false }}"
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
        let (kind, binding) = resource(var.space, &module.types[var.ty].inner);
        let usage = if kind == "Buffer" {
            format!("self.{name}.as_entire_binding()")
        } else {
            format!("wgpu::BindingResource::{kind}(self.{name})")
        };
        let (fields, layout, entries): &mut (String, String, String) =
            groups.entry(b.group).or_default();
        writeln!(fields, "pub {name}: &'a wgpu::{kind},").unwrap();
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
