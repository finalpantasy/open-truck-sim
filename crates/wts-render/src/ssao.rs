//! Screen-space ambient occlusion: ground-truth AO with bent normals, to the behaviour spec of the stock
//! frame (`effects/ssao.md`, written from its shaders and captures).
//!
//! This renderer is forward, so the "G-buffer" is a pre-pass: opaque and cut-out draws are drawn once more with
//! depth writes and a colour target holding the shading normal (world axes) and the view distance
//! (`draw.frag`, `PASS` 5). The main pass then loads that depth and shades each pixel with the occlusion of
//! its own pixel (`fx_ao.glsl`): ambient, the sun's visibility and each local light, and the paint's reflection.
//!
//! Passes (each a Tracy zone while recording), all full-screen compute over images that stay in `GENERAL`:
//! 1. `ssao_z`: distance to a 4-level chain (level 0 from the pre-pass, then box averages), all four levels and the
//!    next frame's depth history in one dispatch (16x16 tiles, the levels reduced in shared memory);
//! 2. `ssao_gtao`: one horizon slice per pixel, a 4x4 noise tile and a per-frame angle;
//! 3. `ssao_blur` horizontal, then vertical, which also writes the reflection occlusion (blue) and, in the same
//!    dispatch, the temporal blend with last frame's result reprojected by the camera motion; it writes the
//!    next frame's history as well, so no copy is needed (two history images swap each frame);
//! 4. quality 1 only: `ssao_upscale` from half to full resolution.
//!
//! Quality (env `WTS_SSAO_QUALITY` 1, 2 or 3, default 2): 1 half resolution with the upscale, 2 full, 3 full with
//! 16 samples a side and no temporal filter (the stock table; the temporal flag at 3 is inferred). `WTS_SSAO=0`
//! turns the whole effect off: no pre-pass, no compute, the shading as before it existed.

use anyhow::Result;
use ash::vk;
use bytemuck::{Pod, Zeroable};
use glam::{DVec3, Mat3, Vec3};
use gpu_allocator::MemoryLocation;

use crate::ctx::{Buf, Ctx, Img};
use crate::{Camera, barrier};

/// `deferred_param_ao_apply_params` as captured: power, direction strength, reflection strength, floor.
pub(crate) const AO_APPLY: [f32; 4] = [1.2, 0.5, 1.0, 0.36];
/// The pre-pass target: world normal in xyz, the distance along the view axis in w.
pub(crate) const GBUF_FORMAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;
const Z_FORMAT: vk::Format = vk::Format::R16_SFLOAT;
const AO_FORMAT: vk::Format = vk::Format::R8G8B8A8_UNORM;
const Z_LEVELS: u32 = 4;

/// The stock quality table (spec 1.1): samples per side, radius (m), thin-occluder blend, max range, mip scale.
struct Row {
    half: bool,
    temporal: bool,
    samples: f32,
    mip_scale: f32,
}

fn row(quality: u32) -> Row {
    match quality {
        1 => Row { half: true, temporal: true, samples: 8.0, mip_scale: 0.2 },
        3 => Row { half: false, temporal: false, samples: 16.0, mip_scale: 0.12 },
        _ => Row { half: false, temporal: true, samples: 8.0, mip_scale: 0.2 },
    }
}

/// Matches `Params` in ssao_common.glsl (std140: all `vec4`).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Params {
    cam_right: [f32; 4],
    cam_up: [f32; 4],
    cam_fwd: [f32; 4],
    tan_size: [f32; 4],
    cfg0: [f32; 4],
    cfg1: [f32; 4],
    sharp: [f32; 4],
    ao_apply: [f32; 4],
    prev: [[f32; 4]; 3],
}

struct Gpu {
    gbuf: Img,
    z: Img,
    z_mips: [vk::ImageView; Z_LEVELS as usize],
    /// Two of each history image: the frame reads one and writes the other.
    z_hist: [Img; 2],
    ao: [Img; 2],
    /// Quality 1: the half-resolution result between the temporal pass and the upscale.
    half_out: Option<Img>,
    fin: Img,
    hist: [Img; 2],
    params: Buf,
    sampler: vk::Sampler,
    set_layout: vk::DescriptorSetLayout,
    layout: vk::PipelineLayout,
    pool: vk::DescriptorPool,
    /// Per history parity: z chain, gtao, blur horizontal, blur vertical with temporal, upscale.
    sets: [[vk::DescriptorSet; 5]; 2],
    /// The same order.
    pipes: [vk::Pipeline; 5],
    size: (u32, u32),
    small: (u32, u32),
}

#[derive(Default)]
pub(crate) struct Ssao {
    gpu: Option<Gpu>,
    quality: u32,
    on: bool,
    frame: u32,
    /// The previous frame's camera: position and view-to-world axes (right, up, backward).
    prev: Option<(DVec3, Mat3)>,
    /// Params of the frame being recorded (written by `prepare`).
    use_history: bool,
    /// Which of the two history images this frame reads.
    parity: std::cell::Cell<usize>,
}

impl Ssao {
    /// Whether this frame has the pre-pass and the passes.
    pub(crate) fn active(&self) -> bool {
        self.on && self.gpu.is_some()
    }

    /// The pre-pass target (colour attachment) and its view.
    pub(crate) fn gbuf(&self) -> Option<(vk::Image, vk::ImageView)> {
        self.gpu.as_ref().map(|g| (g.gbuf.image, g.gbuf.view))
    }

    /// The image the camera passes sample.
    pub(crate) fn result_view(&self) -> Option<vk::ImageView> {
        self.gpu.as_ref().map(|g| g.fin.view)
    }

    /// Reads the env, makes the images, pipelines and sets. Returns the effect off when `WTS_SSAO=0`.
    pub(crate) fn new(ctx: &mut Ctx, w: u32, h: u32) -> Result<Self> {
        let off = std::env::var("WTS_SSAO").is_ok_and(|v| v.trim() == "0");
        let quality = std::env::var("WTS_SSAO_QUALITY").ok().and_then(|v| v.trim().parse::<u32>().ok()).filter(|q| (1..=3).contains(q)).unwrap_or(2);
        if off {
            return Ok(Ssao { quality, ..Ssao::default() });
        }
        let gpu = Gpu::new(ctx, w, h, quality)?;
        Ok(Ssao { gpu: Some(gpu), quality, on: true, frame: 0, prev: None, use_history: false, parity: std::cell::Cell::new(0) })
    }

    /// Per frame, before recording: the angle step and the history flag for this camera, and the parameter block.
    /// Returns the camera's right, up and forward in world axes for the frame data.
    pub(crate) fn prepare(&mut self, cam: &Camera, aspect: f32) -> Option<[[f32; 4]; 3]> {
        let g = self.gpu.as_mut()?;
        if !self.on {
            return None;
        }
        let fwd = cam.forward().as_vec3();
        let up = cam.up().as_vec3();
        let right = fwd.cross(up).normalize_or(Vec3::X);
        // View space looks down -z: view to world is (right, up, -fwd).
        let basis = Mat3::from_cols(right, up, -fwd);
        let pos = DVec3::from_array(cam.position);
        let tan_y = (cam.fov_y.to_radians() * 0.5).tan();
        let t = row(self.quality);
        let (m, trans) = match self.prev {
            Some((pp, pb)) => {
                // The same point in the previous view space: M p + t, M = Rp^T Rc, t = Rp^T (pos - prev pos).
                let m = pb.transpose() * basis;
                let t = pb.transpose() * (pos - pp).as_vec3();
                (m, t)
            }
            None => (Mat3::IDENTITY, Vec3::ZERO),
        };
        self.use_history = self.prev.is_some() && t.temporal;
        let row_of = |i: usize| [m.row(i).x, m.row(i).y, m.row(i).z, trans[i]];
        let params = Params {
            cam_right: right.extend(0.0).to_array(),
            cam_up: up.extend(0.0).to_array(),
            cam_fwd: fwd.extend(0.0).to_array(),
            tan_size: [tan_y * aspect, tan_y, g.size.0 as f32, g.size.1 as f32],
            // The angle offset steps through multiples of pi/3 (spec 1.5: six frames; the order is unread).
            cfg0: [(self.frame % 6) as f32 * std::f32::consts::FRAC_PI_3, 0.0, t.samples, 1.2],
            cfg1: [0.974_004, 0.25, t.mip_scale, if self.use_history { 1.0 } else { 0.0 }],
            sharp: [1.0, 3.0, 0.0, 0.0],
            ao_apply: AO_APPLY,
            prev: [row_of(0), row_of(1), row_of(2)],
        };
        g.params.mapped()[..std::mem::size_of::<Params>()].copy_from_slice(bytemuck::bytes_of(&params));
        self.prev = Some((pos, basis));
        self.frame = self.frame.wrapping_add(1);
        Some([right.extend(0.0).to_array(), up.extend(0.0).to_array(), fwd.extend(0.0).to_array()])
    }

    /// The compute passes, after the pre-pass has written the target (which is then in
    /// `SHADER_READ_ONLY_OPTIMAL`). Nothing here waits on or blocks graphics work that does not use the result;
    /// `finish` makes the result visible to the camera pass.
    #[allow(unsafe_op_in_unsafe_fn)]
    pub(crate) unsafe fn record(&self, d: &ash::Device, cb: vk::CommandBuffer) {
        let Some(g) = &self.gpu else { return };
        let t = row(self.quality);
        let compute = vk::PipelineStageFlags2::COMPUTE_SHADER;
        let parity = self.parity.get();
        self.parity.set(1 - parity);
        let sets = &g.sets[parity];
        let sync = |d: &ash::Device| {
            barrier(d, cb, (compute, vk::AccessFlags2::SHADER_STORAGE_WRITE), (compute, vk::AccessFlags2::SHADER_STORAGE_READ | vk::AccessFlags2::SHADER_SAMPLED_READ))
        };
        let dispatch = |d: &ash::Device, pass: usize, tile: u32, size: (u32, u32)| {
            d.cmd_bind_pipeline(cb, vk::PipelineBindPoint::COMPUTE, g.pipes[pass]);
            d.cmd_bind_descriptor_sets(cb, vk::PipelineBindPoint::COMPUTE, g.layout, 0, &[sets[pass]], &[]);
            d.cmd_dispatch(cb, size.0.div_ceil(tile), size.1.div_ceil(tile), 1);
        };
        {
            wts_trace::zone!("ssao zfetch");
            dispatch(d, 0, 16, g.size);
            sync(d);
        }
        {
            wts_trace::zone!("ssao compute");
            dispatch(d, 1, 8, g.small);
            sync(d);
        }
        {
            wts_trace::zone!("ssao blur h");
            dispatch(d, 2, 8, g.small);
            sync(d);
        }
        {
            wts_trace::zone!("ssao blur v and temporal");
            dispatch(d, 3, 8, g.small);
            if t.half {
                sync(d);
            }
        }
        if t.half {
            wts_trace::zone!("ssao upscale");
            dispatch(d, 4, 8, g.size);
        }
    }

    /// Makes the result visible to the fragment shaders of the camera pass.
    #[allow(unsafe_op_in_unsafe_fn)]
    pub(crate) unsafe fn finish(&self, d: &ash::Device, cb: vk::CommandBuffer) {
        barrier(d, cb, (vk::PipelineStageFlags2::COMPUTE_SHADER, vk::AccessFlags2::SHADER_STORAGE_WRITE), (vk::PipelineStageFlags2::FRAGMENT_SHADER, vk::AccessFlags2::SHADER_SAMPLED_READ));
    }

    /// Frames prepared so far (debug dump).
    pub(crate) fn frames(&self) -> u32 {
        self.frame
    }

    /// Debug (env `WTS_SSAO_DUMP=FILE`): the result texture as a raw file, two u32 (width, height) and RGBA8 rows.
    pub(crate) fn dump(&self, ctx: &mut Ctx, path: &str) -> Result<()> {
        let Some(g) = &self.gpu else { return Ok(()) };
        let bytes = u64::from(g.size.0) * u64::from(g.size.1) * 4;
        let mut buf = ctx.buffer(bytes, vk::BufferUsageFlags::TRANSFER_DST, MemoryLocation::GpuToCpu, "ssao dump")?;
        let (d, img, b) = (ctx.device.clone(), g.fin.image, buf.buf);
        let extent = vk::Extent3D { width: g.size.0, height: g.size.1, depth: 1 };
        let layers = vk::ImageSubresourceLayers::default().aspect_mask(vk::ImageAspectFlags::COLOR).layer_count(1);
        ctx.once(|cb| unsafe { d.cmd_copy_image_to_buffer(cb, img, vk::ImageLayout::GENERAL, b, &[vk::BufferImageCopy::default().image_subresource(layers).image_extent(extent)]) })?;
        let mut out = Vec::with_capacity(bytes as usize + 8);
        out.extend_from_slice(&g.size.0.to_le_bytes());
        out.extend_from_slice(&g.size.1.to_le_bytes());
        out.extend_from_slice(&buf.mapped()[..bytes as usize]);
        ctx.free_buffer(buf);
        std::fs::write(path, out)?;
        Ok(())
    }

    pub(crate) fn destroy(&mut self, ctx: &mut Ctx) {
        if let Some(g) = self.gpu.take() {
            g.destroy(ctx);
        }
    }
}

impl Gpu {
    fn new(ctx: &mut Ctx, w: u32, h: u32, quality: u32) -> Result<Self> {
        let t = row(quality);
        let small = if t.half { (w.div_ceil(2), h.div_ceil(2)) } else { (w, h) };
        let img = |ctx: &mut Ctx, fmt: vk::Format, size: (u32, u32), levels: u32, usage: vk::ImageUsageFlags, name: &str| -> Result<Img> {
            ctx.image(
                &vk::ImageCreateInfo::default()
                    .image_type(vk::ImageType::TYPE_2D)
                    .format(fmt)
                    .extent(vk::Extent3D { width: size.0, height: size.1, depth: 1 })
                    .mip_levels(levels)
                    .array_layers(1)
                    .samples(vk::SampleCountFlags::TYPE_1)
                    .usage(usage),
                vk::ImageAspectFlags::COLOR,
                name,
            )
        };
        let storage = vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::TRANSFER_DST;
        let gbuf = img(ctx, GBUF_FORMAT, (w, h), 1, vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED, "ssao normal and depth")?;
        let z = img(ctx, Z_FORMAT, (w, h), Z_LEVELS, storage, "ssao depth chain")?;
        let z_hist = [img(ctx, Z_FORMAT, (w, h), 1, storage, "ssao depth history a")?, img(ctx, Z_FORMAT, (w, h), 1, storage, "ssao depth history b")?];
        let ao = [img(ctx, AO_FORMAT, small, 1, storage, "ssao a")?, img(ctx, AO_FORMAT, small, 1, storage, "ssao b")?];
        let half_out = if t.half { Some(img(ctx, AO_FORMAT, small, 1, storage, "ssao temporal (half)")?) } else { None };
        let fin = img(ctx, AO_FORMAT, (w, h), 1, storage, "ssao result")?;
        let hist = [img(ctx, AO_FORMAT, small, 1, storage, "ssao history a")?, img(ctx, AO_FORMAT, small, 1, storage, "ssao history b")?];
        let params = ctx.buffer(std::mem::size_of::<Params>() as u64, vk::BufferUsageFlags::UNIFORM_BUFFER, MemoryLocation::CpuToGpu, "ssao params")?;
        let d = ctx.device.clone();
        let z_mips: [vk::ImageView; Z_LEVELS as usize] = {
            let mut v = [vk::ImageView::null(); Z_LEVELS as usize];
            for (level, slot) in v.iter_mut().enumerate() {
                let range = vk::ImageSubresourceRange::default().aspect_mask(vk::ImageAspectFlags::COLOR).base_mip_level(level as u32).level_count(1).layer_count(1);
                *slot = unsafe { d.create_image_view(&vk::ImageViewCreateInfo::default().image(z.image).view_type(vk::ImageViewType::TYPE_2D).format(Z_FORMAT).subresource_range(range), None)? };
            }
            v
        };
        unsafe {
            let sampler = d.create_sampler(
                &vk::SamplerCreateInfo::default()
                    .mag_filter(vk::Filter::LINEAR)
                    .min_filter(vk::Filter::LINEAR)
                    .mipmap_mode(vk::SamplerMipmapMode::NEAREST)
                    .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .max_lod(Z_LEVELS as f32),
                None,
            )?;
            let stage = vk::ShaderStageFlags::COMPUTE;
            // 0 params; 1 pre-pass target, 2 distance chain, 3 pass input, 4 AO history, 5 depth history (sampled);
            // 6 to 9 distance levels 0 to 3, 10 next depth history, 11 pass output, 12 next AO history (storage).
            let ty = |b: u32| match b {
                0 => vk::DescriptorType::UNIFORM_BUFFER,
                1..=5 => vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
                _ => vk::DescriptorType::STORAGE_IMAGE,
            };
            let bindings: Vec<vk::DescriptorSetLayoutBinding<'_>> = (0..13).map(|b| vk::DescriptorSetLayoutBinding::default().binding(b).descriptor_type(ty(b)).descriptor_count(1).stage_flags(stage)).collect();
            let set_layout = d.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings), None)?;
            let layout = d.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&[set_layout]), None)?;
            let sizes = [
                vk::DescriptorPoolSize { ty: vk::DescriptorType::UNIFORM_BUFFER, descriptor_count: 10 },
                vk::DescriptorPoolSize { ty: vk::DescriptorType::COMBINED_IMAGE_SAMPLER, descriptor_count: 10 * 5 },
                vk::DescriptorPoolSize { ty: vk::DescriptorType::STORAGE_IMAGE, descriptor_count: 10 * 7 },
            ];
            let pool = d.create_descriptor_pool(&vk::DescriptorPoolCreateInfo::default().max_sets(10).pool_sizes(&sizes), None)?;
            let got = d.allocate_descriptor_sets(&vk::DescriptorSetAllocateInfo::default().descriptor_pool(pool).set_layouts(&[set_layout; 10]))?;
            let mut sets = [[vk::DescriptorSet::null(); 5]; 2];
            for (i, s) in got.into_iter().enumerate() {
                sets[i / 5][i % 5] = s;
            }

            // Per pass: the input and output of the AO chain (a harmless default where unused).
            let general = vk::ImageLayout::GENERAL;
            let temporal_out = half_out.as_ref().unwrap_or(&fin);
            let plan = [
                (ao[0].view, ao[0].view),         // z chain
                (ao[0].view, ao[0].view),         // gtao: writes a
                (ao[0].view, ao[1].view),         // blur horizontal: a to b
                (ao[1].view, temporal_out.view),  // blur vertical and temporal: b to the temporal result
                (temporal_out.view, fin.view),    // upscale
            ];
            let samp = |view: vk::ImageView, layout: vk::ImageLayout| vk::DescriptorImageInfo::default().sampler(sampler).image_view(view).image_layout(layout);
            let ubo = [vk::DescriptorBufferInfo::default().buffer(params.buf).range(std::mem::size_of::<Params>() as u64)];
            for (parity, per_pass) in sets.iter().enumerate() {
                for (set, (src, dst)) in per_pass.iter().zip(plan) {
                    let sampled = [
                        samp(gbuf.view, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL),
                        samp(z.view, general),
                        samp(src, general),
                        samp(hist[parity].view, general),
                        samp(z_hist[parity].view, general),
                    ];
                    let store = |view: vk::ImageView| [vk::DescriptorImageInfo::default().image_view(view).image_layout(general)];
                    let stores = [store(z_mips[0]), store(z_mips[1]), store(z_mips[2]), store(z_mips[3]), store(z_hist[1 - parity].view), store(dst), store(hist[1 - parity].view)];
                    let cis = vk::DescriptorType::COMBINED_IMAGE_SAMPLER;
                    let write = |binding: u32, ty: vk::DescriptorType| vk::WriteDescriptorSet::default().dst_set(*set).dst_binding(binding).descriptor_type(ty);
                    let mut writes = vec![write(0, vk::DescriptorType::UNIFORM_BUFFER).buffer_info(&ubo)];
                    for (i, info) in sampled.iter().enumerate() {
                        writes.push(write(1 + i as u32, cis).image_info(std::slice::from_ref(info)));
                    }
                    for (i, info) in stores.iter().enumerate() {
                        writes.push(write(6 + i as u32, vk::DescriptorType::STORAGE_IMAGE).image_info(info));
                    }
                    d.update_descriptor_sets(&writes, &[]);
                }
            }

            // Pipelines; the blur is one shader with the axis as a specialization constant.
            let codes: [&[u8]; 5] = [
                include_bytes!(concat!(env!("OUT_DIR"), "/ssao_z.comp.spv")),
                include_bytes!(concat!(env!("OUT_DIR"), "/ssao_gtao.comp.spv")),
                include_bytes!(concat!(env!("OUT_DIR"), "/ssao_blur.comp.spv")),
                include_bytes!(concat!(env!("OUT_DIR"), "/ssao_blur.comp.spv")),
                include_bytes!(concat!(env!("OUT_DIR"), "/ssao_upscale.comp.spv")),
            ];
            let mut pipes = [vk::Pipeline::null(); 5];
            for (i, (p, code)) in pipes.iter_mut().zip(codes).enumerate() {
                let module = crate::shader(&d, code)?;
                let vertical = u32::from(i == 3).to_le_bytes();
                let entries = [vk::SpecializationMapEntry::default().constant_id(0).offset(0).size(4)];
                let spec = vk::SpecializationInfo::default().map_entries(&entries).data(&vertical);
                let mut stage_info = vk::PipelineShaderStageCreateInfo::default().stage(stage).module(module).name(c"main");
                if i == 2 || i == 3 {
                    stage_info = stage_info.specialization_info(&spec);
                }
                let made = d.create_compute_pipelines(vk::PipelineCache::null(), &[vk::ComputePipelineCreateInfo::default().layout(layout).stage(stage_info)], None);
                d.destroy_shader_module(module, None);
                *p = made.map_err(|(_, e)| e)?[0];
            }

            // Every image but the pre-pass target lives in GENERAL; the history starts empty (the first frame ignores it).
            let all = [z.image, z_hist[0].image, z_hist[1].image, ao[0].image, ao[1].image, fin.image, hist[0].image, hist[1].image];
            let extra = half_out.as_ref().map(|i| i.image);
            ctx.once(|cb| {
                for image in all.iter().copied().chain(extra) {
                    let levels = if image == z.image { Z_LEVELS } else { 1 };
                    let b = [vk::ImageMemoryBarrier2::default()
                        .image(image)
                        .old_layout(vk::ImageLayout::UNDEFINED)
                        .new_layout(general)
                        .src_stage_mask(vk::PipelineStageFlags2::NONE)
                        .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
                        .dst_access_mask(vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE)
                        .subresource_range(vk::ImageSubresourceRange::default().aspect_mask(vk::ImageAspectFlags::COLOR).level_count(levels).layer_count(1))];
                    d.cmd_pipeline_barrier2(cb, &vk::DependencyInfo::default().image_memory_barriers(&b));
                }
            })?;
            Ok(Gpu { gbuf, z, z_mips, z_hist, ao, half_out, fin, hist, params, sampler, set_layout, layout, pool, sets, pipes, size: (w, h), small })
        }
    }

    fn destroy(self, ctx: &mut Ctx) {
        let d = ctx.device.clone();
        unsafe {
            for p in self.pipes {
                d.destroy_pipeline(p, None);
            }
            d.destroy_descriptor_pool(self.pool, None);
            d.destroy_pipeline_layout(self.layout, None);
            d.destroy_descriptor_set_layout(self.set_layout, None);
            d.destroy_sampler(self.sampler, None);
            for v in self.z_mips {
                d.destroy_image_view(v, None);
            }
        }
        for i in [self.gbuf, self.z, self.fin].into_iter().chain(self.z_hist).chain(self.hist).chain(self.ao).chain(self.half_out) {
            ctx.free_image(i);
        }
        ctx.free_buffer(self.params);
    }
}
