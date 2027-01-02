//! Headless verification only. The product render lane owns device and buffer lifetime.
use std::{
    cell::Cell,
    marker::PhantomData,
    sync::{Condvar, Mutex, OnceLock},
    thread::LocalKey,
    time::Duration,
};
use wgpu::{BufferUsages as Usage, util::DeviceExt};

#[must_use]
struct GpuPermit {
    state: &'static (Mutex<usize>, Condvar),
    held: &'static LocalKey<Cell<bool>>,
    _not_send: PhantomData<*const ()>,
}

impl Drop for GpuPermit {
    fn drop(&mut self) {
        self.held.set(false);
        let mut avail = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        *avail += 1;
        self.state.1.notify_one();
    }
}

fn gpu_permit() -> GpuPermit {
    static GPU_SEM: (Mutex<usize>, Condvar) = (Mutex::new(2), Condvar::new());
    thread_local! {
        static GPU_HELD: Cell<bool> = const { Cell::new(false) };
    }
    assert!(
        !GPU_HELD.get(),
        "thread already holds a GPU permit; drop the previous permit before acquiring another"
    );
    let mut avail = GPU_SEM.0.lock().unwrap_or_else(|e| e.into_inner());
    while *avail == 0 {
        avail = GPU_SEM.1.wait(avail).unwrap_or_else(|e| e.into_inner());
    }
    *avail -= 1;
    drop(avail);
    GPU_HELD.set(true);
    GpuPermit {
        state: &GPU_SEM,
        held: &GPU_HELD,
        _not_send: PhantomData,
    }
}

#[test]
fn reentrant_gpu_permit_panics_instead_of_deadlocking() {
    let first = gpu_permit();
    let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _second = gpu_permit();
    })) else {
        panic!("re-entrant gpu_permit must panic instead of deadlocking");
    };
    let message = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("");
    assert!(
        message.contains("already holds a GPU permit"),
        "unexpected panic message: {message}"
    );
    drop(first);

    let unwound = std::panic::catch_unwind(|| {
        let _held = gpu_permit();
        panic!("simulated failure while holding permit");
    });
    assert!(unwound.is_err());
    let _again = gpu_permit();
}

fn shared_device() -> (wgpu::Device, wgpu::Queue) {
    static GPU: OnceLock<(wgpu::Device, wgpu::Queue)> = OnceLock::new();
    GPU.get_or_init(|| {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .unwrap();
        eprintln!("adapter {}", adapter.get_info().name);
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features: wgpu::Features::TIMESTAMP_QUERY,
            ..Default::default()
        }))
        .unwrap()
    })
    .clone()
}

pub struct Compute {
    _permit: GpuPermit,
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::ComputePipeline,
    group: wgpu::BindGroup,
    uniform: wgpu::Buffer,
    output: wgpu::Buffer,
    queries: wgpu::QuerySet,
}

impl Compute {
    pub fn new(
        shader: &str,
        entry: &str,
        assets: &[u32],
        state: &[u32],
        bytes: u64,
        pairs: u32,
    ) -> Self {
        let _permit = gpu_permit();
        let (device, queue) = shared_device();
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("animation"),
            source: wgpu::ShaderSource::Wgsl(shader.into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("animation"),
            layout: None,
            module: &module,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            cache: None,
        });
        let create = |size, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let storage = |words: &[u32]| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytemuck::cast_slice(words),
                usage: Usage::STORAGE,
            })
        };
        let uniform = create(16, Usage::UNIFORM | Usage::COPY_DST);
        let assets = storage(assets);
        let state = storage(state);
        let output = create(bytes, Usage::STORAGE | Usage::COPY_SRC);
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: assets.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: state.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: output.as_entire_binding(),
                },
            ],
        });
        let queries = device.create_query_set(&wgpu::QuerySetDescriptor {
            label: None,
            ty: wgpu::QueryType::Timestamp,
            count: pairs * 2,
        });
        Self {
            _permit,
            device,
            queue,
            pipeline,
            group,
            uniform,
            output,
            queries,
        }
    }

    pub fn run(&self, time: [u32; 4], groups: u32, pair: u32) {
        self.queue
            .write_buffer(&self.uniform, 0, bytemuck::bytes_of(&time));
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: None,
                timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                    query_set: &self.queries,
                    beginning_of_pass_write_index: Some(pair * 2),
                    end_of_pass_write_index: Some(pair * 2 + 1),
                }),
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.group, &[]);
            pass.dispatch_workgroups(groups, 1, 1);
        }
        self.queue.submit([encoder.finish()]);
    }

    fn read<T: bytemuck::Pod>(&self, source: &wgpu::Buffer) -> Vec<T> {
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: source.size(),
            usage: Usage::COPY_DST | Usage::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(source, 0, &buffer, 0, source.size());
        self.queue.submit([encoder.finish()]);
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, |result| result.unwrap());
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(Duration::from_secs(60)),
            })
            .unwrap();
        let raw = buffer.slice(..).get_mapped_range().unwrap();
        bytemuck::cast_slice(&raw).to_vec()
    }

    pub fn output<T: bytemuck::Pod>(&self) -> Vec<T> {
        self.read(&self.output)
    }

    pub fn times_ns(&self) -> Vec<u64> {
        let count = self.queries.count();
        let resolved = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 8 * u64::from(count),
            usage: Usage::QUERY_RESOLVE | Usage::COPY_SRC,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.resolve_query_set(&self.queries, 0..count, &resolved, 0);
        self.queue.submit([encoder.finish()]);
        let period = f64::from(self.queue.get_timestamp_period());
        self.read::<[u64; 2]>(&resolved)
            .into_iter()
            .map(|[a, b]| ((b - a) as f64 * period).round() as u64)
            .collect()
    }
}
