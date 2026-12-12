//! Delayed pass timestamps. A full readback ring loses a measurement, never
//! stalls rendering. No global recorder, device-lifetime leaks or clock reads.
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};

const QUERIES: u32 = 14;
const BYTES: u64 = QUERIES as u64 * size_of::<u64>() as u64;

#[derive(Clone, Copy, Debug)]
pub struct Timing {
    pub frame: u64,
    pub animation_ns: Option<u64>,
    pub motion_ns: Option<u64>,
    pub water_ns: Option<u64>,
    pub cull_ns: Option<u64>,
    pub shadow_ns: u64,
    pub world_ns: u64,
    pub composite_ns: u64,
    pub span_ns: u64,
}

struct Slot {
    buffer: wgpu::Buffer,
    ready: Arc<AtomicU8>,
    frame: Option<(u64, [bool; 4])>,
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

    pub fn compute(&self, stage: u32) -> wgpu::ComputePassTimestampWrites<'_> {
        wgpu::ComputePassTimestampWrites {
            query_set: &self.queries,
            beginning_of_pass_write_index: Some(2 * stage),
            end_of_pass_write_index: Some(2 * stage + 1),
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
        enabled: [bool; 4],
    ) -> Option<usize> {
        let index = self.slots.iter().position(|s| s.frame.is_none())?;
        let slot = &mut self.slots[index];
        slot.frame = Some((frame, enabled));
        encoder.resolve_query_set(&self.queries, 0..QUERIES, &self.resolve, 0);
        encoder.copy_buffer_to_buffer(&self.resolve, 0, &slot.buffer, 0, BYTES);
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
            let (frame, [animation, cull, motion, water]) = slot.frame.take()?;
            if status != 1 {
                continue;
            }
            let stamps = slot
                .buffer
                .slice(..)
                .get_mapped_range()
                .map(|data| bytemuck::pod_read_unaligned::<[u64; QUERIES as usize]>(&data));
            slot.buffer.unmap();
            let Ok(times) = stamps else { continue };
            let first = if animation {
                0
            } else if cull {
                2
            } else if motion {
                4
            } else {
                6
            };
            let ns = |a: usize, b: usize| {
                (times[b].saturating_sub(times[a]) as f64 * self.period).round() as u64
            };
            return Some(Timing {
                frame,
                animation_ns: animation.then(|| ns(0, 1)),
                cull_ns: cull.then(|| ns(2, 3)),
                motion_ns: motion.then(|| ns(4, 5)),
                shadow_ns: ns(6, 7),
                world_ns: ns(8, 9),
                water_ns: water.then(|| ns(10, 11)),
                composite_ns: ns(12, 13),
                span_ns: ns(first, 13),
            });
        }
        None
    }
}
