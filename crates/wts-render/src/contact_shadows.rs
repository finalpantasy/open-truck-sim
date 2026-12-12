//! Bend-style Screen-Space Contact Shadows (`shaders/contact_shadow.comp`).
//!
//! Reuses the SSAO pre-pass G-buffer (world normal + linear view-Z) to raymarch short
//! sun-direction contact rays in screen space, adding micro-contact occlusion for tires,
//! curbs, fences, and foliage without heap allocation.

use anyhow::Result;
use ash::vk;
use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3};
use gpu_allocator::MemoryLocation;

use crate::ctx::{Buf, Ctx, Img};
use crate::{Camera, barrier, image_barrier, shader};

const FORMAT: vk::Format = vk::Format::R8_UNORM;
const MAX_DIST_M: f32 = 0.65;
const THICKNESS_M: f32 = 0.09;
const MAX_VIEW_Z_M: f32 = 45.0;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Params {
    view_proj: [[f32; 4]; 4],
    cam_right: [f32; 4],
    cam_up: [f32; 4],
    cam_fwd: [f32; 4],
    sun_dir: [f32; 4],
    cfg: [f32; 4],
}

struct Gpu {
    tex: Img,
    params: Buf,
    sampler: vk::Sampler,
    set_layout: vk::DescriptorSetLayout,
    layout: vk::PipelineLayout,
    pool: vk::DescriptorPool,
    set: vk::DescriptorSet,
    pipe: vk::Pipeline,
    size: (u32, u32),
}

#[derive(Default)]
pub(crate) struct ContactShadows {
    gpu: Option<Gpu>,
    frame: u32,
}

impl ContactShadows {
    pub(crate) fn new(ctx: &mut Ctx, w: u32, h: u32, gbuf_view: vk::ImageView) -> Result<Self> {
        let gpu = Gpu::new(ctx, w, h, gbuf_view)?;
        Ok(Self {
            gpu: Some(gpu),
            frame: 0,
        })
    }

    pub(crate) fn result_view(&self) -> Option<vk::ImageView> {
        self.gpu.as_ref().map(|g| g.tex.view)
    }

    pub(crate) fn active(&self) -> bool {
        self.gpu.is_some()
    }

    pub(crate) fn prepare(&mut self, cam: &Camera, view_proj: Mat4, sun: Vec3, aspect: f32) {
        let Some(g) = &mut self.gpu else { return };
        let fwd = cam.forward().as_vec3();
        let up = cam.up().as_vec3();
        let right = fwd.cross(up).normalize_or(Vec3::X);
        let tan_y = (cam.fov_y.to_radians() * 0.5).tan();
        let params = Params {
            view_proj: view_proj.to_cols_array_2d(),
            cam_right: [right.x, right.y, right.z, tan_y * aspect],
            cam_up: [up.x, up.y, up.z, tan_y],
            cam_fwd: [fwd.x, fwd.y, fwd.z, f32::from_bits(self.frame)],
            sun_dir: [sun.x, sun.y, sun.z, MAX_DIST_M],
            cfg: [g.size.0 as f32, g.size.1 as f32, THICKNESS_M, MAX_VIEW_Z_M],
        };
        g.params.mapped()[..std::mem::size_of::<Params>()]
            .copy_from_slice(bytemuck::bytes_of(&params));
        self.frame = self.frame.wrapping_add(1);
    }

    /// Dispatches the compute raymarch after `gbuf` is in `SHADER_READ_ONLY_OPTIMAL`.
    #[allow(unsafe_op_in_unsafe_fn)]
    pub(crate) unsafe fn record(&self, d: &ash::Device, cb: vk::CommandBuffer) {
        let Some(g) = &self.gpu else { return };
        wts_trace::zone!("contact shadows");
        image_barrier(
            d,
            cb,
            g.tex.image,
            vk::ImageAspectFlags::COLOR,
            vk::ImageLayout::UNDEFINED,
            vk::ImageLayout::GENERAL,
            (
                vk::PipelineStageFlags2::FRAGMENT_SHADER,
                vk::AccessFlags2::NONE,
            ),
            (
                vk::PipelineStageFlags2::COMPUTE_SHADER,
                vk::AccessFlags2::SHADER_STORAGE_WRITE,
            ),
        );
        d.cmd_bind_pipeline(cb, vk::PipelineBindPoint::COMPUTE, g.pipe);
        d.cmd_bind_descriptor_sets(
            cb,
            vk::PipelineBindPoint::COMPUTE,
            g.layout,
            0,
            &[g.set],
            &[],
        );
        d.cmd_dispatch(cb, g.size.0.div_ceil(8), g.size.1.div_ceil(8), 1);
    }

    /// Makes `tex` visible to the camera fragment shaders.
    #[allow(unsafe_op_in_unsafe_fn)]
    pub(crate) unsafe fn finish(&self, d: &ash::Device, cb: vk::CommandBuffer) {
        let Some(g) = &self.gpu else { return };
        barrier(
            d,
            cb,
            (
                vk::PipelineStageFlags2::COMPUTE_SHADER,
                vk::AccessFlags2::SHADER_STORAGE_WRITE,
            ),
            (
                vk::PipelineStageFlags2::FRAGMENT_SHADER,
                vk::AccessFlags2::SHADER_SAMPLED_READ,
            ),
        );
        let _ = g;
    }

    pub(crate) fn destroy(&mut self, ctx: &mut Ctx) {
        if let Some(g) = self.gpu.take() {
            g.destroy(ctx);
        }
    }
}

impl Gpu {
    fn new(ctx: &mut Ctx, w: u32, h: u32, gbuf_view: vk::ImageView) -> Result<Self> {
        let tex = ctx.image(
            &vk::ImageCreateInfo::default()
                .image_type(vk::ImageType::TYPE_2D)
                .format(FORMAT)
                .extent(vk::Extent3D {
                    width: w,
                    height: h,
                    depth: 1,
                })
                .mip_levels(1)
                .array_layers(1)
                .samples(vk::SampleCountFlags::TYPE_1)
                .usage(vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::SAMPLED),
            vk::ImageAspectFlags::COLOR,
            "contact shadows",
        )?;
        let params = ctx.buffer(
            std::mem::size_of::<Params>() as u64,
            vk::BufferUsageFlags::UNIFORM_BUFFER,
            MemoryLocation::CpuToGpu,
            "contact shadow params",
        )?;
        let d = ctx.device.clone();
        unsafe {
            let sampler = d.create_sampler(
                &vk::SamplerCreateInfo::default()
                    .mag_filter(vk::Filter::NEAREST)
                    .min_filter(vk::Filter::NEAREST)
                    .mipmap_mode(vk::SamplerMipmapMode::NEAREST)
                    .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE),
                None,
            )?;
            let stage = vk::ShaderStageFlags::COMPUTE;
            let bindings = [
                vk::DescriptorSetLayoutBinding::default()
                    .binding(0)
                    .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
                    .descriptor_count(1)
                    .stage_flags(stage),
                vk::DescriptorSetLayoutBinding::default()
                    .binding(1)
                    .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                    .descriptor_count(1)
                    .stage_flags(stage),
                vk::DescriptorSetLayoutBinding::default()
                    .binding(2)
                    .descriptor_type(vk::DescriptorType::STORAGE_IMAGE)
                    .descriptor_count(1)
                    .stage_flags(stage),
            ];
            let set_layout = d.create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
                None,
            )?;
            let layout = d.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default().set_layouts(&[set_layout]),
                None,
            )?;
            let pool_sizes = [
                vk::DescriptorPoolSize {
                    ty: vk::DescriptorType::UNIFORM_BUFFER,
                    descriptor_count: 1,
                },
                vk::DescriptorPoolSize {
                    ty: vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
                    descriptor_count: 1,
                },
                vk::DescriptorPoolSize {
                    ty: vk::DescriptorType::STORAGE_IMAGE,
                    descriptor_count: 1,
                },
            ];
            let pool = d.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(1)
                    .pool_sizes(&pool_sizes),
                None,
            )?;
            let set = d.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(pool)
                    .set_layouts(&[set_layout]),
            )?[0];
            let ubo = [vk::DescriptorBufferInfo::default()
                .buffer(params.buf)
                .range(vk::WHOLE_SIZE)];
            let gbuf_info = [vk::DescriptorImageInfo::default()
                .sampler(sampler)
                .image_view(gbuf_view)
                .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
            let out_info = [vk::DescriptorImageInfo::default()
                .image_view(tex.view)
                .image_layout(vk::ImageLayout::GENERAL)];
            let writes = [
                vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(0)
                    .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
                    .buffer_info(&ubo),
                vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(1)
                    .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                    .image_info(&gbuf_info),
                vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(2)
                    .descriptor_type(vk::DescriptorType::STORAGE_IMAGE)
                    .image_info(&out_info),
            ];
            d.update_descriptor_sets(&writes, &[]);

            let mod_ = shader(
                &d,
                include_bytes!(concat!(env!("OUT_DIR"), "/contact_shadow.comp.spv")),
            )?;
            let info = vk::ComputePipelineCreateInfo::default()
                .stage(
                    vk::PipelineShaderStageCreateInfo::default()
                        .stage(vk::ShaderStageFlags::COMPUTE)
                        .module(mod_)
                        .name(c"main"),
                )
                .layout(layout);
            let pipe = d
                .create_compute_pipelines(vk::PipelineCache::null(), &[info], None)
                .map_err(|(_, e)| e)?[0];
            d.destroy_shader_module(mod_, None);

            Ok(Self {
                tex,
                params,
                sampler,
                set_layout,
                layout,
                pool,
                set,
                pipe,
                size: (w, h),
            })
        }
    }

    fn destroy(self, ctx: &mut Ctx) {
        unsafe {
            let d = &ctx.device;
            d.destroy_pipeline(self.pipe, None);
            d.destroy_descriptor_pool(self.pool, None);
            d.destroy_pipeline_layout(self.layout, None);
            d.destroy_descriptor_set_layout(self.set_layout, None);
            d.destroy_sampler(self.sampler, None);
        }
        ctx.free_image(self.tex);
        ctx.free_buffer(self.params);
    }
}
