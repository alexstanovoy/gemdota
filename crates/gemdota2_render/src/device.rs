//! Single centralized WebGPU adapter/device limits bridge for `gemdota2_render` (G28).
use crate::{
    Batching, Error,
    gpu::{GpuFrame, GpuMaterial, GpuVertex},
};

/// Immutable device limits snapshot used for validation inside `gemdota2_render`.
#[derive(Clone, Debug)]
pub(crate) struct Limits {
    buffer_cap: u64,
    storage_cap: u64,
    max_storage_binding: u64,
    max_uniform_binding: u64,
    max_texture_2d: u32,
    max_array_layers: u32,
    max_workgroups_per_dim: u32,
    max_bind_groups: u32,
    max_bindings_per_bind_group: u32,
    max_vertex_buffers: u32,
    max_vertex_attributes: u32,
    max_vertex_stride: u32,
    max_sampled_textures: u32,
    max_samplers: u32,
    max_storage_buffers: u32,
    max_compute_workgroup_size_x: u32,
    max_compute_invocations: u32,
    max_compute_workgroup_storage: u32,
}

impl Limits {
    pub fn from_device(device: &wgpu::Device) -> Self {
        Self::from_wgpu(&device.limits())
    }

    pub fn from_wgpu(limits: &wgpu::Limits) -> Self {
        let buffer_cap = limits.max_buffer_size;
        let max_storage_binding = limits.max_storage_buffer_binding_size;
        Self {
            buffer_cap,
            storage_cap: max_storage_binding.min(buffer_cap),
            max_storage_binding,
            max_uniform_binding: limits.max_uniform_buffer_binding_size,
            max_texture_2d: limits.max_texture_dimension_2d,
            max_array_layers: limits.max_texture_array_layers,
            max_workgroups_per_dim: limits.max_compute_workgroups_per_dimension,
            max_bind_groups: limits.max_bind_groups,
            max_bindings_per_bind_group: limits.max_bindings_per_bind_group,
            max_vertex_buffers: limits.max_vertex_buffers,
            max_vertex_attributes: limits.max_vertex_attributes,
            max_vertex_stride: limits.max_vertex_buffer_array_stride,
            max_sampled_textures: limits.max_sampled_textures_per_shader_stage,
            max_samplers: limits.max_samplers_per_shader_stage,
            max_storage_buffers: limits.max_storage_buffers_per_shader_stage,
            max_compute_workgroup_size_x: limits.max_compute_workgroup_size_x,
            max_compute_invocations: limits.max_compute_invocations_per_workgroup,
            max_compute_workgroup_storage: limits.max_compute_workgroup_storage_size,
        }
    }

    pub fn with_max_bytes(mut self, max_bytes: u64) -> Self {
        self.buffer_cap = self.buffer_cap.min(max_bytes);
        self.storage_cap = self.max_storage_binding.min(self.buffer_cap);
        self
    }

    pub const fn buffer_cap(&self) -> u64 {
        self.buffer_cap
    }

    pub const fn storage_cap(&self) -> u64 {
        self.storage_cap
    }

    pub const fn max_storage_binding(&self) -> u64 {
        self.max_storage_binding
    }

    pub const fn max_texture_2d(&self) -> u32 {
        self.max_texture_2d
    }

    pub const fn max_array_layers(&self) -> u32 {
        self.max_array_layers
    }

    pub const fn max_workgroups_per_dim(&self) -> u32 {
        self.max_workgroups_per_dim
    }

    pub fn validate_pipelines(&self, batching: Batching) -> Result<(), Error> {
        if self.max_bind_groups < 3
            || self.max_bindings_per_bind_group < 9
            || self.max_vertex_buffers < 2
            || self.max_vertex_attributes < 10
            || (self.max_vertex_stride as usize) < size_of::<GpuVertex>()
            || self.max_sampled_textures < 13
            || self.max_samplers < 3
            || self.max_storage_buffers < 2
            || self.max_uniform_binding < size_of::<GpuFrame>() as u64
            || self.max_storage_binding < size_of::<GpuMaterial>() as u64
            || self.buffer_cap < size_of::<GpuFrame>() as u64
        {
            return Err(Error::Limit("WebGPU surface pipeline limits"));
        }
        if batching == Batching::Indirect
            && (self.max_compute_workgroup_size_x < 64
                || self.max_compute_invocations < 64
                || self.max_compute_workgroup_storage < 260
                || self.max_storage_buffers < 4)
        {
            return Err(Error::Limit(
                "indirect compaction workgroup or storage bindings",
            ));
        }
        Ok(())
    }
}
