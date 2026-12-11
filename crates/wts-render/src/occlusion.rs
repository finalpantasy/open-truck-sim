//! Measuring only: how much of what the culling emits to the camera passes
//! is hidden behind the frame's final depth buffer. This is the size of what
//! occlusion culling could remove; it is not occlusion culling and no frame
//! uses it unless a measuring run asks.
//!
//! [`Renderer::measure_hidden`] renders one frame with the depth buffer kept,
//! has a compute pass write the bounding sphere of every emitted camera draw,
//! reads the depth buffer back and tests each sphere on the CPU two ways:
//!
//! - **exact**: the sphere's screen rectangle against every depth texel under
//!   it at full resolution. The most any test of bounding spheres against
//!   this depth buffer can hide.
//! - **Hi-Z**: the same rectangle against at most 2x2 texels of a depth
//!   pyramid (each level keeps the farthest depth of the 2x2 below it), the
//!   test a GPU Hi-Z pass would run.
//!
//! The sphere's screen rectangle is the tight bound of a perspective-projected
//! sphere (Mara and McGuire, "2D Polyhedral Bounds of a Clipped,
//! Perspective-Projected 3D Sphere", JCGT 2013). A sphere that reaches the
//! near plane counts as visible.
//!
//! [`Renderer::set_hidden_mask`] then lets a measuring run draw frames
//! without the hidden draws, to time what their removal saves and to check
//! that the picture does not change.

use std::time::Instant;

use anyhow::{Result, bail};
use ash::vk;
use bytemuck::{Pod, Zeroable};
use glam::Vec3;
use gpu_allocator::MemoryLocation;

use crate::ctx::Buf;
use crate::gpu_types::MAT_VEG;
use crate::timing::BAND_EDGES_M;
use crate::{A_DRAW, Camera, Renderer, image_barrier};

/// Records kept per camera bucket.
const REC_CAP: u32 = 1 << 18;
/// Bits in the mask: every draw slot the draw array can ever hold.
const MASK_WORDS: u64 = 1 << 20;

#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
struct Rec {
    sphere: [f32; 4],
    /// triangles, material flags, draw slot, bucket
    info: [u32; 4],
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Tally {
    pub draws: u64,
    pub triangles: u64,
}

impl Tally {
    fn add(&mut self, triangles: u32) {
        self.draws += 1;
        self.triangles += u64::from(triangles);
    }
}

/// Counts indexed `[bucket][band][class]`: bucket 0 opaque, 1 cut-out,
/// 2 blended; band as in [`BAND_EDGES_M`]; class 0 plants, 1 everything else.
pub type Cells = [[[Tally; 2]; 4]; 3];

#[derive(Debug, Default, Clone)]
pub struct HiddenReport {
    /// Every draw the culling emitted to the camera passes.
    pub total: Cells,
    pub hidden_exact: Cells,
    pub hidden_hiz: Cells,
    /// Draws whose sphere reaches the near plane (counted visible).
    pub near_plane: Tally,
    /// Emitted draws beyond the record buffer (not tested, not in `total`).
    pub truncated: u64,
    /// One bit per draw slot, set for the draws in `hidden_hiz` / `hidden_exact`.
    pub mask_hiz: Vec<u32>,
    pub mask_exact: Vec<u32>,
    /// CPU time of the test itself (not a frame cost; for the record).
    pub test_ms: f64,
}

impl HiddenReport {
    pub fn sum(cells: &Cells) -> Tally {
        let mut t = Tally::default();
        for c in cells.iter().flatten().flatten() {
            t.draws += c.draws;
            t.triangles += c.triangles;
        }
        t
    }
}

pub(crate) struct Occl {
    set_layout: vk::DescriptorSetLayout,
    pub layout: vk::PipelineLayout,
    pool: vk::DescriptorPool,
    pub set: vk::DescriptorSet,
    records_pipe: vk::Pipeline,
    pub cull_mask: vk::Pipeline,
    records: Buf,
    mask: Buf,
    depth: Buf,
    pub mask_on: bool,
    pub ordered: bool,
}

impl Occl {
    pub fn destroy(self, r: &mut crate::ctx::Ctx) {
        let d = r.device.clone();
        unsafe {
            d.destroy_pipeline(self.records_pipe, None);
            d.destroy_pipeline(self.cull_mask, None);
            d.destroy_pipeline_layout(self.layout, None);
            d.destroy_descriptor_pool(self.pool, None);
            d.destroy_descriptor_set_layout(self.set_layout, None);
        }
        for b in [self.records, self.mask, self.depth] {
            r.free_buffer(b);
        }
    }
}

impl Renderer {
    fn ensure_occl(&mut self) -> Result<()> {
        if self.occl.is_some() {
            return Ok(());
        }
        let d = self.ctx.device.clone();
        let ssbo = vk::DescriptorType::STORAGE_BUFFER;
        let bindings = [
            vk::DescriptorSetLayoutBinding::default().binding(0).descriptor_type(ssbo).descriptor_count(1).stage_flags(vk::ShaderStageFlags::COMPUTE),
            vk::DescriptorSetLayoutBinding::default().binding(1).descriptor_type(ssbo).descriptor_count(1).stage_flags(vk::ShaderStageFlags::COMPUTE),
        ];
        let (w, h) = (self.opts.width * self.opts.supersample, self.opts.height * self.opts.supersample);
        let records = self.ctx.buffer(3 * u64::from(REC_CAP) * size_of::<Rec>() as u64, vk::BufferUsageFlags::STORAGE_BUFFER, MemoryLocation::GpuToCpu, "measure: draw records")?;
        let mut mask = self.ctx.buffer(MASK_WORDS * 4, vk::BufferUsageFlags::STORAGE_BUFFER, MemoryLocation::CpuToGpu, "measure: hidden mask")?;
        mask.mapped()[..(MASK_WORDS * 4) as usize].fill(0);
        let depth = self.ctx.buffer(u64::from(w) * u64::from(h) * 4, vk::BufferUsageFlags::TRANSFER_DST, MemoryLocation::GpuToCpu, "measure: depth readback")?;
        let (occl_spv, cull_mask_spv) = crate::measure_spirv();
        unsafe {
            let set_layout = d.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings), None)?;
            let push = [vk::PushConstantRange::default().stage_flags(vk::ShaderStageFlags::ALL).size(4)];
            let layout = d.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&[self.pipes.set_layout, self.compact.set_layout(), set_layout]).push_constant_ranges(&push), None)?;
            let sizes = [vk::DescriptorPoolSize { ty: ssbo, descriptor_count: 2 }];
            let pool = d.create_descriptor_pool(&vk::DescriptorPoolCreateInfo::default().max_sets(1).pool_sizes(&sizes), None)?;
            let set = d.allocate_descriptor_sets(&vk::DescriptorSetAllocateInfo::default().descriptor_pool(pool).set_layouts(&[set_layout]))?[0];
            let info = |b: vk::Buffer| [vk::DescriptorBufferInfo::default().buffer(b).range(vk::WHOLE_SIZE)];
            let (ri, mi) = (info(records.buf), info(mask.buf));
            d.update_descriptor_sets(
                &[
                    vk::WriteDescriptorSet::default().dst_set(set).dst_binding(0).descriptor_type(ssbo).buffer_info(&ri),
                    vk::WriteDescriptorSet::default().dst_set(set).dst_binding(1).descriptor_type(ssbo).buffer_info(&mi),
                ],
                &[],
            );
            let mut pipes = [vk::Pipeline::null(); 2];
            for (p, code) in pipes.iter_mut().zip([occl_spv, cull_mask_spv]) {
                let module = crate::shader(&d, code)?;
                let made = d.create_compute_pipelines(
                    vk::PipelineCache::null(),
                    &[vk::ComputePipelineCreateInfo::default()
                        .layout(layout)
                        .stage(vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::COMPUTE).module(module).name(c"main"))],
                    None,
                );
                d.destroy_shader_module(module, None);
                *p = made.map_err(|(_, e)| e)?[0];
            }
            self.occl = Some(Box::new(Occl { set_layout, layout, pool, set, records_pipe: pipes[0], cull_mask: pipes[1], records, mask, depth, mask_on: false, ordered: false }));
        }
        Ok(())
    }

    /// Draws the following frames without the draws whose bit is set in `mask`
    /// (one bit per draw slot, as [`HiddenReport::mask_hiz`]); `None` draws
    /// everything again. The camera passes only: shadows keep every caster.
    /// Valid while the scene's draw slots do not change (a parked camera with
    /// streaming at rest).
    pub fn set_hidden_mask(&mut self, mask: Option<&[u32]>) -> Result<()> {
        self.ensure_occl()?;
        // The frame that last read the mask has finished: `render` waits for the GPU.
        let o = self.occl.as_mut().unwrap();
        match mask {
            Some(m) => {
                if m.len() as u64 > MASK_WORDS {
                    bail!("hidden mask of {} words, room for {MASK_WORDS}", m.len());
                }
                let bytes: &[u8] = bytemuck::cast_slice(m);
                let dst = &mut o.mask.mapped()[..(MASK_WORDS * 4) as usize];
                dst[..bytes.len()].copy_from_slice(bytes);
                dst[bytes.len()..].fill(0);
                o.mask_on = true;
            }
            None => {
                o.mask.mapped()[..(MASK_WORDS * 4) as usize].fill(0);
                o.mask_on = false;
            }
        }
        Ok(())
    }

    /// Kept for measuring runs written before the culling compacted its commands in draw-slot
    /// order (compact.rs): the draw order is now the same every frame, with or without a hidden
    /// mask, so this only records the request.
    pub fn set_ordered_culling(&mut self, on: bool) -> Result<()> {
        self.ensure_occl()?;
        self.occl.as_mut().unwrap().ordered = on;
        Ok(())
    }

    /// Renders one frame from `cam` and counts the camera draws hidden behind
    /// its final depth buffer. See the module text. Not a frame cost: it
    /// allocates and takes tens of milliseconds.
    pub fn measure_hidden(&mut self, cam: &Camera) -> Result<HiddenReport> {
        self.ensure_occl()?;
        let was_masked = std::mem::replace(&mut self.occl.as_mut().unwrap().mask_on, false);
        self.keep_depth = true;
        let rendered = self.render(cam);
        self.keep_depth = false;
        rendered?;
        let counts = [self.stats.draws[0], self.stats.draws[1], self.stats.draws[2]];
        let (w, h) = (self.opts.width * self.opts.supersample, self.opts.height * self.opts.supersample);
        let d = self.ctx.device.clone();
        {
            let o = self.occl.as_ref().unwrap();
            let (layout, pipe, sets, depth_image, depth_buf) = (o.layout, o.records_pipe, [self.set, self.compact.set, o.set], self.depth.image, o.depth.buf);
            self.ctx.once(|cb| unsafe {
                d.cmd_bind_descriptor_sets(cb, vk::PipelineBindPoint::COMPUTE, layout, 0, &sets, &[]);
                d.cmd_bind_pipeline(cb, vk::PipelineBindPoint::COMPUTE, pipe);
                for (bucket, &count) in counts.iter().enumerate() {
                    d.cmd_push_constants(cb, layout, vk::ShaderStageFlags::ALL, 0, &(bucket as u32).to_le_bytes());
                    d.cmd_dispatch(cb, count.min(REC_CAP).div_ceil(64).max(1), 1, 1);
                }
                image_barrier(
                    &d,
                    cb,
                    depth_image,
                    vk::ImageAspectFlags::DEPTH,
                    vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    (vk::PipelineStageFlags2::EARLY_FRAGMENT_TESTS | vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS, vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE),
                    (vk::PipelineStageFlags2::COPY, vk::AccessFlags2::TRANSFER_READ),
                );
                d.cmd_copy_image_to_buffer(
                    cb,
                    depth_image,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    depth_buf,
                    &[vk::BufferImageCopy::default()
                        .image_subresource(vk::ImageSubresourceLayers::default().aspect_mask(vk::ImageAspectFlags::DEPTH).layer_count(1))
                        .image_extent(vk::Extent3D { width: w, height: h, depth: 1 })],
                );
            })?;
        }
        let started = Instant::now();
        let slots = self.arenas[A_DRAW].ranges.cap().max(1);
        // Must match `Renderer::frame_data`.
        let view = cam.view();
        let proj = glam::camera::rh::proj::vulkan::perspective_infinite_reverse(cam.fov_y.to_radians(), self.opts.width as f32 / self.opts.height as f32, cam.near);
        let o = self.occl.as_mut().unwrap();
        o.mask_on = was_masked;
        let depth: Vec<f32> = bytemuck::pod_collect_to_vec(&o.depth.mapped()[..(w * h * 4) as usize]);
        let pyramid = Pyramid::build(depth, w as usize, h as usize);
        let rec_bytes = &o.records.mapped()[..3 * REC_CAP as usize * size_of::<Rec>()];
        let mut report = HiddenReport { mask_hiz: vec![0; slots.div_ceil(32) as usize], mask_exact: vec![0; slots.div_ceil(32) as usize], ..HiddenReport::default() };
        for (bucket, &count) in counts.iter().enumerate() {
            report.truncated += u64::from(count.saturating_sub(REC_CAP));
            let first = bucket * REC_CAP as usize * size_of::<Rec>();
            for j in 0..count.min(REC_CAP) as usize {
                let rec: Rec = bytemuck::pod_read_unaligned(&rec_bytes[first + j * size_of::<Rec>()..first + (j + 1) * size_of::<Rec>()]);
                let c = Vec3::new(rec.sphere[0], rec.sphere[1], rec.sphere[2]);
                let r = rec.sphere[3];
                let [tris, flags, slot, _] = rec.info;
                let dist = (c.length() - r).max(0.05);
                let band = (0..4).find(|&b| dist < BAND_EDGES_M[b + 1]).unwrap_or(3);
                let class = usize::from(flags & MAT_VEG == 0);
                report.total[bucket][band][class].add(tris);
                let v = view.transform_point3(c);
                // Right-handed view space looks down -Z.
                let z = -v.z;
                if z <= r + cam.near {
                    report.near_plane.add(tris);
                    continue;
                }
                // Tangent slopes of the sphere's silhouette on each axis.
                let slopes = |a: f32| {
                    let t = (a * a + z * z - r * r).sqrt();
                    ((t * a - r * z) / (t * z + r * a), (t * a + r * z) / (t * z - r * a))
                };
                let ((x0, x1), (y0, y1)) = (slopes(v.x), slopes(v.y));
                let a = proj.project_point3(Vec3::new(x0, y0, -1.0));
                let b = proj.project_point3(Vec3::new(x1, y1, -1.0));
                let nearest = proj.project_point3(Vec3::new(0.0, 0.0, -(z - r))).z;
                let px = |ndc: f32, size: u32| (ndc * 0.5 + 0.5) * size as f32;
                // One texel of margin for rounding in the projection.
                let lo = |p: f32, size: u32| (p.floor() as i64 - 1).clamp(0, i64::from(size) - 1) as usize;
                let hi = |p: f32, size: u32| (p.ceil() as i64).clamp(0, i64::from(size) - 1) as usize;
                let (ax, bx) = (px(a.x.min(b.x), w), px(a.x.max(b.x), w));
                let (ay, by) = (px(a.y.min(b.y), h), px(a.y.max(b.y), h));
                if bx < 0.0 || by < 0.0 || ax > w as f32 || ay > h as f32 {
                    // Off screen: the frustum test let it through by its sphere. Not an occlusion result.
                    continue;
                }
                let rect = (lo(ax, w), lo(ay, h), hi(bx, w), hi(by, h));
                if pyramid.hidden_exact(rect, nearest) {
                    report.hidden_exact[bucket][band][class].add(tris);
                    report.mask_exact[(slot >> 5) as usize] |= 1 << (slot & 31);
                    if pyramid.hidden_hiz(rect, nearest) {
                        report.hidden_hiz[bucket][band][class].add(tris);
                        report.mask_hiz[(slot >> 5) as usize] |= 1 << (slot & 31);
                    }
                }
            }
        }
        report.test_ms = started.elapsed().as_secs_f64() * 1e3;
        Ok(report)
    }
}

/// The depth buffer and its "farthest of 2x2" mips. Reverse-Z: smaller is farther.
struct Pyramid {
    /// (width, height, texels) per level; level 0 is the depth buffer.
    levels: Vec<(usize, usize, Vec<f32>)>,
}

impl Pyramid {
    fn build(depth: Vec<f32>, w: usize, h: usize) -> Self {
        let mut levels = vec![(w, h, depth)];
        loop {
            let (pw, ph, prev) = levels.last().unwrap();
            if *pw == 1 && *ph == 1 {
                break;
            }
            let (nw, nh) = (pw.div_ceil(2), ph.div_ceil(2));
            let mut next = vec![0.0f32; nw * nh];
            for y in 0..nh {
                let (y0, y1) = (2 * y, (2 * y + 1).min(ph - 1));
                for x in 0..nw {
                    let (x0, x1) = (2 * x, (2 * x + 1).min(pw - 1));
                    next[y * nw + x] = prev[y0 * pw + x0].min(prev[y0 * pw + x1]).min(prev[y1 * pw + x0]).min(prev[y1 * pw + x1]);
                }
            }
            levels.push((nw, nh, next));
        }
        Pyramid { levels }
    }

    /// Every texel under `rect` (inclusive) is nearer than `nearest`.
    fn hidden_exact(&self, (x0, y0, x1, y1): (usize, usize, usize, usize), nearest: f32) -> bool {
        let (w, _, d) = &self.levels[0];
        (y0..=y1).all(|y| d[y * w + x0..=y * w + x1].iter().all(|&t| t > nearest))
    }

    /// The lowest level where `rect` spans at most 2x2 texels: all of them nearer than `nearest`.
    fn hidden_hiz(&self, (x0, y0, x1, y1): (usize, usize, usize, usize), nearest: f32) -> bool {
        let mut l = 0;
        while (x1 >> l) - (x0 >> l) > 1 || (y1 >> l) - (y0 >> l) > 1 {
            l += 1;
        }
        let (w, _, d) = &self.levels[l.min(self.levels.len() - 1)];
        (y0 >> l..=y1 >> l).all(|y| (x0 >> l..=x1 >> l).all(|x| d[y * w + x] > nearest))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pyramid_keeps_the_farthest_depth() {
        // 5x3, everything near (0.9) but one far texel (0.1) at (4, 2).
        let mut depth = vec![0.9f32; 15];
        depth[2 * 5 + 4] = 0.1;
        let p = Pyramid::build(depth, 5, 3);
        assert_eq!(p.levels.last().unwrap().2, vec![0.1]);
        // A rectangle away from the far texel is hidden for anything behind 0.9 ...
        assert!(p.hidden_exact((0, 0, 3, 1), 0.5));
        assert!(p.hidden_hiz((0, 0, 1, 1), 0.5));
        // ... the far texel shows whatever is nearer than it.
        assert!(!p.hidden_exact((0, 0, 4, 2), 0.5));
        assert!(!p.hidden_hiz((0, 0, 4, 2), 0.5));
        // Hi-Z is never less careful than the exact test.
        for x1 in 0..5 {
            for y1 in 0..3 {
                assert!(!p.hidden_hiz((0, 0, x1, y1), 0.5) || p.hidden_exact((0, 0, x1, y1), 0.5));
            }
        }
    }
}
