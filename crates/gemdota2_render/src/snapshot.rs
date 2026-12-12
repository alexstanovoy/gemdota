//! Test-only downloads. No mapped buffers or CPU reference comparisons during play.
use crate::{Batching, Config, Error, Renderer, Scene, cull, gpu::*, texture::extent};
use wgpu::{Buffer, BufferUsages as U, CommandEncoder, Texture};

#[derive(Debug, PartialEq, Eq)]
pub struct Draw {
    pub shadow: bool,
    pub index_count: u32,
    pub first_index: u32,
    pub base_vertex: i32,
    pub first_instance: u32,
    /// Global slot index and material index in the actual instance order.
    pub visible: Vec<[u32; 2]>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub draws: Vec<Draw>,
    /// Physical bytes in target order, with row padding removed.
    pub color: Vec<u8>,
    /// Depth32Float bits in raster order.
    pub depth: Vec<u32>,
}

impl Renderer {
    /// Compare the production primitive on the same machine with exactly the
    /// same scene, device, API and submission history.
    pub fn new_float(device: &wgpu::Device, queue: &wgpu::Queue, config: Config, scene: &Scene<'_>) -> Result<Self, Error> {
        Self::create(device, queue, config, scene, false)
    }

    /// Check GPU-resident transform and palette records against the applied
    /// deltas and compaction against the CPU cull before returning the frame.
    pub async fn snapshot(&self, output: &Texture) -> Result<Snapshot, Error> {
        let frame = self.previous.as_ref().ok_or(Error::Readback("no frame"))?;
        if output.format().block_copy_size(None) != Some(4) || !output.usage().contains(wgpu::TextureUsages::COPY_SRC)
            || [output.width(),output.height()] != self.config.size || output.sample_count() != 1
            || output.format().remove_srgb_suffix() != self.config.format.remove_srgb_suffix() {
            return Err(Error::Readback("expected matching copyable RGBA8 or BGRA8 target"));
        }
        let [width, height] = self.config.size;
        let stride = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let image_bytes = u64::from(stride) * u64::from(height);
        let b = &self.buffers;
        let size = image_bytes * 2 + b.draws.size() + b.visible.size() + b.slots.size() + b.bones.size();
        let staging = self.staging(size)?;
        let mut encoder = self.device.create_command_encoder(&Default::default());
        for (offset, texture) in [(0,output), (image_bytes,self.targets.depth.texture())] {
            encoder.copy_texture_to_buffer(texture.as_image_copy(), wgpu::TexelCopyBufferInfo {
                buffer: &staging, layout: wgpu::TexelCopyBufferLayout {
                    offset, bytes_per_row: Some(stride), rows_per_image: None,
                }
            }, extent(self.config.size, 1));
        }
        let mut offset = image_bytes * 2;
        for source in [&b.draws,&b.visible,&b.slots,&b.bones] {
            encoder.copy_buffer_to_buffer(source, 0, &staging, offset, source.size());
            offset += source.size();
        }
        let bytes = self.map(encoder, staging).await?;
        let images = bytes[..(image_bytes * 2) as usize].chunks_exact(image_bytes as usize);
        let mut images = images.map(|data| data.chunks_exact(stride as usize)
            .flat_map(|row| &row[..width as usize * 4]).copied().collect::<Vec<_>>());
        let color = images.next().expect("color");
        let depth = words(&images.next().expect("depth"));
        let tail = &bytes[(image_bytes * 2) as usize..];
        let (draw_bytes,tail) = tail.split_at(b.draws.size() as usize);
        let (indices,tail) = tail.split_at(b.visible.size() as usize);
        let (slots,bones) = tail.split_at(b.slots.size() as usize);
        if slots[..size_of_val(self.state.slots.as_slice())] != *bytemuck::cast_slice::<_,u8>(&self.state.slots) {
            return Err(Error::Readback("instance table"));
        }
        if bones[..size_of_val(self.state.bones.as_slice())] != *bytemuck::cast_slice::<_,u8>(&self.state.bones) {
            return Err(Error::Readback("bone table"));
        }
        let mut reference = self.draws.clone();
        let mut expected = vec![[0;2];indices.len() / 8];
        cull::compact(frame, &self.state.slots, &self.buckets, &mut reference, &mut expected);
        let gpu: Vec<GpuDraw> = words(draw_bytes);
        let indices: Vec<[u32;2]> = words(indices);
        let mut draws = Vec::new();
        for (i, bucket) in self.buckets.iter().enumerate() {
            let draw = if self.config.batching == Batching::Direct { self.draws[i] } else { gpu[i] };
            if draw != reference[i] { return Err(Error::Readback("indirect arguments")); }
            let range = bucket.output as usize..(bucket.output+draw.instance_count) as usize;
            if indices[range.clone()] != expected[range.clone()] { return Err(Error::Readback("visible instance order")); }
            draws.push(Draw { shadow: bucket.plane_base != 0, index_count: draw.index_count,
                first_index: draw.first_index, base_vertex: draw.base_vertex, first_instance: draw.first_instance,
                visible: indices[range].to_vec() });
        }
        Ok(Snapshot { color, depth, draws })
    }

    fn staging(&self, size: u64) -> Result<Buffer, Error> {
        if size > self.device.limits().max_buffer_size { return Err(Error::Limit("snapshot buffer")); }
        Ok(self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("snapshot"), size, usage: U::MAP_READ | U::COPY_DST, mapped_at_creation: false,
        }))
    }

    async fn map(&self, encoder: CommandEncoder, staging: Buffer) -> Result<Vec<u8>, Error> {
        let index = self.queue.submit([encoder.finish()]);
        let (tx, rx) = futures_channel::oneshot::channel();
        staging.slice(..).map_async(wgpu::MapMode::Read, move |result| { let _ = tx.send(result); });
        self.device.poll(wgpu::PollType::Wait {
            submission_index: Some(index), timeout: Some(std::time::Duration::from_secs(30)),
        }).map_err(|_| Error::Readback("device poll"))?;
        rx.await.map_err(|_| Error::Readback("map canceled"))?.map_err(|_| Error::Readback("map buffer"))?;
        let bytes = staging.slice(..).get_mapped_range().map_err(|_| Error::Readback("map range"))?.to_vec();
        staging.unmap();
        Ok(bytes)
    }
}

fn words<T: bytemuck::Pod>(bytes: &[u8]) -> Vec<T> {
    bytes.chunks_exact(size_of::<T>()).map(bytemuck::pod_read_unaligned).collect()
}
