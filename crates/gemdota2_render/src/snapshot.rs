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
    /// Birth ID, parent ID and sampled Q16.16 center/radius in renderer order.
    pub particle_rows: Vec<u8>,
    pub particles: Vec<([u32; 4], [i32; 4])>,
    pub palettes: Vec<crate::Bone>,
    pub draws: Vec<Draw>,
    /// Physical bytes in target order, with row padding removed.
    pub color: Vec<u8>,
    /// Depth32Float bits in raster order.
    pub depth: Vec<u32>,
}

impl Renderer {
    /// Compare the production primitive on the same machine with exactly the
    /// same scene, device, API and submission history.
    pub fn new_float(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        config: Config,
        scene: &Scene<'_>,
    ) -> Result<Self, Error> {
        Self::create(device, queue, config, scene, false)
    }

    /// Check GPU-resident transform and palette records against the applied
    /// deltas and compaction against the CPU cull before returning the frame.
    pub async fn snapshot(&self, output: &Texture) -> Result<Snapshot, Error> {
        let frame = self.previous.as_ref().ok_or(Error::Readback("no frame"))?;
        if output.format().block_copy_size(None) != Some(4)
            || !output.usage().contains(wgpu::TextureUsages::COPY_SRC)
            || [output.width(), output.height()] != self.config.size
            || output.sample_count() != 1
            || output.format().remove_srgb_suffix()
                != crate::texture::to_wgpu_format(self.config.format).remove_srgb_suffix()
        {
            return Err(Error::Readback(
                "expected matching copyable RGBA8 or BGRA8 target",
            ));
        }
        let [width, height] = self.config.size;
        let stride = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let image_bytes = u64::from(stride) * u64::from(height);
        let b = &self.buffers;
        let size =
            image_bytes * 2 + b.draws.size() + b.visible.size() + b.slots.size() + b.bones.size();
        let particles = self.particles.as_ref().and_then(|p| p.readback());
        let drawn = particles.map_or(0, |(_, _, count)| count);
        let particle_bytes = drawn * size_of::<GpuSprite>() as u64;
        let rows = drawn * size_of::<GpuParticle>() as u64;
        let staging = self.staging(size + particle_bytes + rows)?;
        let mut encoder = self.device.create_command_encoder(&Default::default());
        for (offset, texture) in [
            (0, output),
            (image_bytes, self.view_state.targets.depth.texture()),
        ] {
            encoder.copy_texture_to_buffer(
                texture.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &staging,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset,
                        bytes_per_row: Some(stride),
                        rows_per_image: None,
                    },
                },
                extent(self.config.size, 1),
            );
        }
        let mut offset = image_bytes * 2;
        for source in [&b.draws, &b.visible, &b.slots, &b.bones] {
            encoder.copy_buffer_to_buffer(source, 0, &staging, offset, source.size());
            offset += source.size();
        }
        if let Some((input, sampled, _)) = particles.filter(|_| drawn > 0) {
            encoder.copy_buffer_to_buffer(sampled, 0, &staging, offset, particle_bytes);
            encoder.copy_buffer_to_buffer(input, 0, &staging, offset + particle_bytes, rows);
        }
        let bytes = self.map(encoder, staging).await?;
        let images = bytes[..(image_bytes * 2) as usize].chunks_exact(image_bytes as usize);
        let mut images = images.map(|data| {
            data.chunks_exact(stride as usize)
                .flat_map(|row| &row[..width as usize * 4])
                .copied()
                .collect::<Vec<_>>()
        });
        let color = images.next().expect("color");
        let depth = words(&images.next().expect("depth"));
        let tail = &bytes[(image_bytes * 2) as usize..];
        let (draw_bytes, tail) = tail.split_at(b.draws.size() as usize);
        let (indices, tail) = tail.split_at(b.visible.size() as usize);
        let (slots, tail) = tail.split_at(b.slots.size() as usize);
        let (bones, particle_data) = tail.split_at(b.bones.size() as usize);
        let (particle_data, particle_rows) = particle_data.split_at(particle_bytes as usize);
        let particles = words::<GpuParticle>(particle_rows)
            .iter()
            .zip(words::<GpuSprite>(particle_data))
            .map(|(row, sampled)| (row.identity, sampled.center_radius))
            .collect();
        if slots[..size_of_val(self.state.slots.as_slice())]
            != *bytemuck::cast_slice::<_, u8>(&self.state.slots)
        {
            return Err(Error::Readback("instance table"));
        }
        if self.animation.is_none()
            && bones[..size_of_val(self.state.bones.as_slice())]
                != *bytemuck::cast_slice::<_, u8>(&self.state.bones)
        {
            return Err(Error::Readback("bone table"));
        }
        let mut reference = self.resident.draws.clone();
        let mut expected = vec![[0; 2]; indices.len() / 8];
        cull::compact(
            frame,
            &self.state.slots,
            &self.resident.buckets,
            &mut reference,
            &mut expected,
        );
        let gpu: Vec<GpuDraw> = words(draw_bytes);
        let indices: Vec<[u32; 2]> = words(indices);
        let mut draws = Vec::new();
        for (i, bucket) in self.resident.buckets.iter().enumerate() {
            let draw = if self.config.batching == Batching::Direct {
                self.resident.draws[i]
            } else {
                gpu[i]
            };
            if draw != reference[i] {
                return Err(Error::Readback("indirect arguments"));
            }
            let range = bucket.output as usize..(bucket.output + draw.instance_count) as usize;
            if indices[range.clone()] != expected[range.clone()] {
                return Err(Error::Readback("visible instance order"));
            }
            draws.push(Draw {
                shadow: bucket.plane_base != 0,
                index_count: draw.index_count,
                first_index: draw.first_index,
                base_vertex: draw.base_vertex,
                first_instance: draw.first_instance,
                visible: indices[range].to_vec(),
            });
        }
        let palettes = words::<GpuBone>(&bones[..size_of_val(self.state.bones.as_slice())])
            .into_iter()
            .map(|b| crate::Bone([b.x, b.y, b.z]))
            .collect();
        Ok(Snapshot {
            particle_rows: particle_rows.to_vec(),
            particles,
            palettes,
            color,
            depth,
            draws,
        })
    }

    fn staging(&self, size: u64) -> Result<Buffer, Error> {
        if size > crate::device::Limits::portable().buffer_cap() {
            return Err(Error::Limit("snapshot buffer"));
        }
        Ok(self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("snapshot"),
            size,
            usage: U::MAP_READ | U::COPY_DST,
            mapped_at_creation: false,
        }))
    }

    async fn map(&self, encoder: CommandEncoder, staging: Buffer) -> Result<Vec<u8>, Error> {
        let index = self.queue.submit([encoder.finish()]);
        let (tx, rx) = futures_channel::oneshot::channel();
        staging
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                // Drop result explicitly if the readback future was canceled before completion.
                drop(tx.send(result));
            });
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(index),
                timeout: Some(std::time::Duration::from_secs(30)),
            })
            .map_err(|_| Error::Readback("device poll"))?;
        rx.await
            .map_err(|_| Error::Readback("map canceled"))?
            .map_err(|_| Error::Readback("map buffer"))?;
        let bytes = staging
            .slice(..)
            .get_mapped_range()
            .map_err(|_| Error::Readback("map range"))?
            .to_vec();
        staging.unmap();
        Ok(bytes)
    }
}

fn words<T: bytemuck::Pod>(bytes: &[u8]) -> Vec<T> {
    bytes
        .chunks_exact(size_of::<T>())
        .map(bytemuck::pod_read_unaligned)
        .collect()
}

/// Exact samples from the same fixed-point functions as the vertex shader.
pub struct Samples {
    pub origin: [i32; 3],
    pub facing: u16,
    pub skinned: Vec<[i32; 3]>,
}

impl Renderer {
    /// One output position per uploaded vertex, in part order, before the
    /// instance transform. Uses the last submitted bracket and palette.
    pub async fn samples(&self, id: crate::InstanceId) -> Result<Samples, Error> {
        use crate::pipeline::{layout, shader};
        use wgpu::util::DeviceExt;
        if self.previous.is_none() || self.state.dirty {
            return Err(Error::Readback("draw the current batch first"));
        }
        let (chunk_idx, request) = self.state.request(id)?;
        let bytes = (u64::from(request[2]) + 1) * 16;
        let limits = crate::device::Limits::portable();
        let groups = request[2].div_ceil(64);
        let vertex_buffer = &self.resident.skinned.chunk(chunk_idx).vertex_buffer;
        if bytes.max(vertex_buffer.size()) > limits.max_storage_binding()
            || groups > limits.max_workgroups_per_dim()
        {
            return Err(Error::Limit("vertex probe"));
        }
        let staging = self.staging(bytes)?;
        let points = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("fixed positions"),
            size: bytes,
            mapped_at_creation: false,
            usage: U::STORAGE | U::COPY_SRC,
        });
        let group = Probe0::layout(&self.device);
        let bind = Probe0 {
            frame: &self.buffers.frame,
            slots: &self.buffers.slots,
            bones: &self.buffers.bones,
            vertices: vertex_buffer,
            points: &points,
            request: &self
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("probe range"),
                    contents: bytemuck::bytes_of(&request),
                    usage: U::UNIFORM,
                }),
        }
        .bind(&self.device, &group);
        let pipeline = self
            .device
            .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("fixed vertex probe"),
                layout: Some(&layout(&self.device, &[Some(&group)])),
                module: &shader(
                    &self.device,
                    "probe",
                    include_str!(concat!(env!("OUT_DIR"), "/probe.wgsl")),
                ),
                entry_point: Some("probe"),
                compilation_options: Default::default(),
                cache: None,
            });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bind, &[]);
            pass.dispatch_workgroups(groups, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&points, 0, &staging, 0, bytes);
        let raw = self.map(encoder, staging).await?;
        let [x, y, z, yaw]: [i32; 4] = bytemuck::pod_read_unaligned(&raw[..16]);
        let skinned = raw[16..]
            .as_chunks::<16>()
            .0
            .iter()
            .map(|row| bytemuck::pod_read_unaligned(&row[..12]))
            .collect();
        Ok(Samples {
            origin: [x, y, z],
            facing: yaw as u16,
            skinned,
        })
    }
}
