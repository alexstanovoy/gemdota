//! Delayed pass timestamps. A full readback ring loses a measurement, never
//! stalls rendering. No global recorder, device-lifetime leaks or clock reads.
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};

const QUERIES: u32 = 8;
const BYTES: u64 = QUERIES as u64 * size_of::<u64>() as u64;

#[derive(Clone, Copy, Debug)]
pub struct Timing {
    pub frame: u64,
    pub cull_ns: Option<u64>,
    pub shadow_ns: u64,
    pub world_ns: u64,
    pub composite_ns: u64,
    pub span_ns: u64,
}

struct Slot {
    buffer: wgpu::Buffer,
    ready: Arc<AtomicU8>,
    frame: Option<(u64, bool)>,
}

pub(crate) struct Timer {
    queries: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    period: f64,
    slots: [Slot; 4],
}

impl Timer {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Option<Self> {
        use wgpu::BufferUsages as U;
        if !device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            return None;
        }
        let buffer = |usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("timestamps"),
                size: BYTES,
                usage,
                mapped_at_creation: false,
            })
        };
        Some(Self {
            queries: device.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some("passes"),
                ty: wgpu::QueryType::Timestamp,
                count: QUERIES,
            }),
            resolve: buffer(U::QUERY_RESOLVE | U::COPY_SRC),
            period: f64::from(queue.get_timestamp_period()),
            slots: std::array::from_fn(|_| Slot {
                buffer: buffer(U::COPY_DST | U::MAP_READ),
                ready: Arc::default(),
                frame: None,
            }),
        })
    }

    pub fn compute(&self) -> wgpu::ComputePassTimestampWrites<'_> {
        wgpu::ComputePassTimestampWrites {
            query_set: &self.queries,
            beginning_of_pass_write_index: Some(0),
            end_of_pass_write_index: Some(1),
        }
    }

    pub fn render(&self, stage: u32) -> wgpu::RenderPassTimestampWrites<'_> {
        wgpu::RenderPassTimestampWrites {
            query_set: &self.queries,
            beginning_of_pass_write_index: Some(stage * 2),
            end_of_pass_write_index: Some(stage * 2 + 1),
        }
    }

    pub fn resolve(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        frame: u64,
        compute: bool,
    ) -> Option<usize> {
        let index = self.slots.iter().position(|s| s.frame.is_none())?;
        let slot = &mut self.slots[index];
        slot.frame = Some((frame, compute));
        let first = if compute { 0 } else { 2 };
        encoder.resolve_query_set(&self.queries, first..QUERIES, &self.resolve, 0);
        encoder.copy_buffer_to_buffer(
            &self.resolve,
            0,
            &slot.buffer,
            0,
            BYTES - u64::from(first) * 8,
        );
        Some(index)
    }

    pub fn submitted(&self, index: usize) {
        let slot = &self.slots[index];
        let ready = Arc::clone(&slot.ready);
        slot.buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                ready.store(if result.is_ok() { 1 } else { 2 }, Ordering::Release);
            });
    }

    pub fn take(&mut self) -> Option<Timing> {
        for slot in &mut self.slots {
            let status = slot.ready.swap(0, Ordering::Acquire);
            if status == 0 {
                continue;
            }
            let (frame, compute) = slot.frame.take()?;
            if status != 1 {
                continue;
            }
            let stamps = slot
                .buffer
                .slice(..)
                .get_mapped_range()
                .map(|data| bytemuck::pod_read_unaligned::<[u64; 8]>(&data));
            slot.buffer.unmap();
            let Ok(times) = stamps else { continue };
            let offset = if compute { 2 } else { 0 };
            let ns = |a: usize, b: usize| {
                (times[b].saturating_sub(times[a]) as f64 * self.period).round() as u64
            };
            return Some(Timing {
                frame,
                cull_ns: compute.then(|| ns(0, 1)),
                shadow_ns: ns(offset, offset + 1),
                world_ns: ns(offset + 2, offset + 3),
                composite_ns: ns(offset + 4, offset + 5),
                span_ns: ns(0, offset + 5),
            });
        }
        None
    }
}
