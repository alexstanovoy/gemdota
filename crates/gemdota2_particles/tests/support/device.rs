//! Shared headless Vulkan compute device helper for particle verification.
//!
//! Included via `#[path]` by both `gemdota2_particles/tests/particles.rs` and
//! `gemdota2_e2e/tests/scenarios/effects.rs`; each crate instantiates its own
//! process-local `OnceLock` device and enforces its own GPU concurrency permit.
use std::sync::OnceLock;
use wgpu::{Device, Queue};

pub fn device() -> (Device, Queue) {
    static GPU: OnceLock<(Device, Queue)> = OnceLock::new();
    GPU.get_or_init(|| {
        pollster::block_on(async {
            let instance =
                wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
            let adapter = instance
                .request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::HighPerformance,
                    ..Default::default()
                })
                .await
                .expect("headless adapter");
            eprintln!("particle device {:?}", adapter.get_info());
            adapter
                .request_device(&wgpu::DeviceDescriptor {
                    required_features: adapter.features() & wgpu::Features::TIMESTAMP_QUERY,
                    ..Default::default()
                })
                .await
                .expect("compute device")
        })
    })
    .clone()
}

pub fn read(device: &Device, queue: &Queue, buffer: &wgpu::Buffer, bytes: u64) -> Vec<u8> {
    if bytes == 0 {
        return Vec::new();
    }
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("particle verification"),
        size: bytes,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_buffer_to_buffer(buffer, 0, &staging, 0, bytes);
    let index = queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    staging
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| tx.send(result).unwrap());
    device
        .poll(wgpu::PollType::Wait {
            submission_index: Some(index),
            timeout: Some(std::time::Duration::from_secs(30)),
        })
        .expect("particle readback");
    rx.recv().unwrap().expect("mapped");
    let values = staging.slice(..).get_mapped_range().unwrap().to_vec();
    staging.unmap();
    values
}
