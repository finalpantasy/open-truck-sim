//! Mirror views: up to [`MAX_MIRRORS`] extra cameras whose pictures show on
//! mirror glass (materials with `MAT_MIRROR`).
//!
//! They go through the same GPU-driven path as the camera view. The one
//! culling pass (`cull.comp`) tests every draw against each mirror view as
//! well and appends its command to that view's three buckets (opaque,
//! cut-out, blended). The views are then drawn with the camera's pipelines
//! into one small picture sheet, before the camera passes, which look the
//! sheet up through the glass's own UV (`mirror_color` in `common.glsl`).
//!
//! What a mirror view does not share with the camera view: its draw distance
//! ([`Renderer::set_mirrors`]), its LOD pick (from its own eye) and its
//! command buckets, which are short ([`MIRROR_CMDS`] commands; a draw past
//! the end is left out). Sun shadows come from the camera's cascades, so only
//! what those cover is shadowed in a mirror.
//!
//! A view whose glass is outside the camera's frustum is not drawn that frame unless the app forces it (the requested mirrors of the seat view, R32).
//! Nothing here allocates per frame: the sheet is made on the first call with
//! a view and kept.

use anyhow::{Result, bail};
use ash::vk;
use glam::{DVec3, Mat4, Vec3, Vec4};

use crate::ctx::Img;
use crate::gpu_types::{Frame, MAX_MIRRORS};
use crate::timing::BindCounts;
use crate::{BUCKETS, COLOR, Camera, DEPTH, Renderer, image_barrier};

/// The first mirror bucket (matches `MIRROR_BUCKET` in common.glsl).
pub(crate) const MIRROR_BUCKET: u32 = BUCKETS as u32;
const MIRROR_PASSES: u32 = 3;
/// Commands a mirror bucket holds. Measured 2026-12-06 on scripted drives with both W900 mirrors
/// at their 80 m range: the busiest bucket asked for 200 at Barstow and 144 in Los Angeles. A full
/// bucket leaves draws out; `ots play --script` fails the run when one fills (`MirrorStats`).
pub(crate) const MIRROR_CMDS: u32 = 4096;
/// Commands of all mirror buckets together, after the camera and cascade buckets.
pub(crate) const EXTRA_CMDS: u64 = MAX_MIRRORS as u64 * MIRROR_PASSES as u64 * MIRROR_CMDS as u64;
/// Bytes of the count array: 7 bucket counts, 7 triangle counts, 15 mirror bucket counts,
/// 5 mirror triangle counts, padding.
pub(crate) const COUNTS_BYTES: u64 = 192;
/// The picture sheet at scale 1, pixels. Env `WTS_MIRROR_SCALE` (0.25 to 4) scales both sides.
pub const SHEET: (u32, u32) = (512, 768);

/// One mirror view for the coming frames.
#[derive(Clone, Copy, Debug, Default)]
pub struct MirrorView {
    /// World position of the view's eye.
    pub position: [f64; 3],
    /// Unit axes of the view in the world: where it looks, its right and its up.
    pub forward: Vec3,
    pub right: Vec3,
    pub up: Vec3,
    /// Tangents of the picture's edges from the view axis: left, right, bottom, top.
    pub tan: [f32; 4],
    /// Near plane, metres along `forward`.
    pub near: f32,
    /// World position of the centre of the mirror glass, and a radius that holds it.
    pub face: [f64; 3],
    pub face_radius: f32,
    /// A driver_side-angle mirror (glass materials with bit 0 of `Material::k[1]` set).
    pub driver_side: bool,
    /// The round lower glass (bit 1 of the glass kind): it takes only its own view, not the main glass's.
    pub small: bool,
    /// The glass's mesh UV to this view's picture (0..1 across, y down): xy scale, zw offset.
    pub uv: [f32; 4],
    /// This view's part of the picture sheet, 0..1: x, y, width, height.
    pub rect: [f32; 4],
}

/// Sums over the frames rendered since the mirrors were first set.
#[derive(Clone, Copy, Debug, Default)]
pub struct MirrorStats {
    pub frames: u64,
    /// Views drawn, summed over the frames.
    pub views: u64,
    pub draws: u64,
    pub triangles: u64,
    /// Most commands one mirror bucket asked for in a frame (over `capacity`: draws were left out).
    pub worst_bucket: u32,
    pub capacity: u32,
    /// The picture sheet, pixels.
    pub sheet: (u32, u32),
}

#[derive(Default)]
pub(crate) struct Mirrors {
    color: Option<Img>,
    depth: Option<Img>,
    size: (u32, u32),
    slot: u32,
    views: [MirrorView; MAX_MIRRORS],
    /// The app's mirror views. Slot `n` culls for the vehicle cube when it is on (cube.rs).
    pub(crate) n: usize,
    range_m: f32,
    /// Bit v: view v is drawn this frame.
    pub(crate) drawn: u32,
    /// The sheet has been drawn to once (its layout is the sampled one between frames).
    pub(crate) ready: bool,
    /// Bit v: view v is drawn every frame ([`Renderer::force_mirror_views`]).
    force: u32,
    stats: MirrorStats,
}

/// What recording the mirror passes needs from the frame being recorded.
pub(crate) struct Pass<'a> {
    pub d: &'a ash::Device,
    pub mesh: Option<&'a ash::ext::mesh_shader::Device>,
    pub cb: vk::CommandBuffer,
    pub layout: vk::PipelineLayout,
    pub draw: [vk::Pipeline; 4],
    pub sky: vk::Pipeline,
    pub cmds: vk::Buffer,
    pub counts: vk::Buffer,
    pub draw_cap: u32,
    pub stride: u64,
}

fn frustum_planes(vp: Mat4) -> [Vec4; 5] {
    let (r0, r1, r2, r3) = (vp.row(0), vp.row(1), vp.row(2), vp.row(3));
    let plane = |p: Vec4| p / p.truncate().length();
    [plane(r3 + r0), plane(r3 - r0), plane(r3 + r1), plane(r3 - r1), plane(r3 - r2)]
}

/// The glass kind a view serves, as `Material::k` carries it: bit 0 the driver's side, bit 1 the round lower glass. A glass takes the
/// nearest view of its own kind only: with the side bit alone the lower part of a main glass was nearer the lower glass's view and
/// showed that view's picture through the main glass's texture coordinates (a cut across the mirror).
pub fn face_kind(driver_side: bool, small: bool) -> u32 {
    u32::from(driver_side) | (u32::from(small) << 1)
}

impl Mirrors {
    /// Pixel rectangle of view `v` on the sheet.
    fn pixels(&self, v: usize) -> vk::Rect2D {
        let r = self.views[v].rect;
        let (w, h) = (self.size.0 as f32, self.size.1 as f32);
        let (x0, y0) = ((r[0] * w).round() as i32, (r[1] * h).round() as i32);
        let (x1, y1) = (((r[0] + r[2]) * w).round() as i32, ((r[1] + r[3]) * h).round() as i32);
        vk::Rect2D { offset: vk::Offset2D { x: x0, y: y0 }, extent: vk::Extent2D { width: (x1 - x0).max(1) as u32, height: (y1 - y0).max(1) as u32 } }
    }

    /// Records the views drawn this frame. The cascades' atlas is readable and the
    /// descriptor set (and, on the classic path, the index buffer) is bound.
    pub(crate) unsafe fn record(&self, p: &Pass<'_>) -> BindCounts {
        let mut binds = BindCounts::default();
        let (Some(color), Some(depth), true) = (&self.color, &self.depth, self.drawn & ((1 << self.n) - 1) != 0) else { return binds };
        let (d, cb) = (p.d, p.cb);
        let none = (vk::PipelineStageFlags2::NONE, vk::AccessFlags2::NONE);
        let color_write = (vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT, vk::AccessFlags2::COLOR_ATTACHMENT_WRITE | vk::AccessFlags2::COLOR_ATTACHMENT_READ);
        let sampled = (vk::PipelineStageFlags2::FRAGMENT_SHADER, vk::AccessFlags2::SHADER_SAMPLED_READ);
        unsafe {
            let old = if self.ready { vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL } else { vk::ImageLayout::UNDEFINED };
            image_barrier(d, cb, color.image, vk::ImageAspectFlags::COLOR, old, vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL, if self.ready { sampled } else { none }, color_write);
            image_barrier(
                d,
                cb,
                depth.image,
                vk::ImageAspectFlags::DEPTH,
                vk::ImageLayout::UNDEFINED,
                vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL,
                none,
                (
                    vk::PipelineStageFlags2::EARLY_FRAGMENT_TESTS | vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS,
                    vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE | vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_READ,
                ),
            );
            // A view that is not drawn this frame keeps its last picture.
            let color_att = [vk::RenderingAttachmentInfo::default()
                .image_view(color.view)
                .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .load_op(if self.ready { vk::AttachmentLoadOp::LOAD } else { vk::AttachmentLoadOp::CLEAR })
                .store_op(vk::AttachmentStoreOp::STORE)];
            let depth_att = vk::RenderingAttachmentInfo::default()
                .image_view(depth.view)
                .image_layout(vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL)
                .load_op(vk::AttachmentLoadOp::CLEAR)
                .store_op(vk::AttachmentStoreOp::DONT_CARE)
                .clear_value(vk::ClearValue { depth_stencil: vk::ClearDepthStencilValue { depth: 0.0, stencil: 0 } });
            let area = vk::Rect2D { offset: vk::Offset2D::default(), extent: vk::Extent2D { width: self.size.0, height: self.size.1 } };
            d.cmd_begin_rendering(cb, &vk::RenderingInfo::default().render_area(area).layer_count(1).color_attachments(&color_att).depth_attachment(&depth_att));
            let first = u64::from(BUCKETS as u32) * u64::from(p.draw_cap);
            for v in 0..self.n {
                if self.drawn >> v & 1 == 0 {
                    continue;
                }
                let rect = self.pixels(v);
                d.cmd_set_viewport(cb, 0, &[vk::Viewport { x: rect.offset.x as f32, y: rect.offset.y as f32, width: rect.extent.width as f32, height: rect.extent.height as f32, min_depth: 0.0, max_depth: 1.0 }]);
                d.cmd_set_scissor(cb, 0, &[rect]);
                for pass in 0..MIRROR_PASSES {
                    let local = v as u32 * MIRROR_PASSES + pass;
                    d.cmd_push_constants(cb, p.layout, vk::ShaderStageFlags::ALL, 0, &(MIRROR_BUCKET + local).to_le_bytes());
                    if pass == 2 {
                        // The sky after everything that writes depth, as in the camera view.
                        d.cmd_bind_pipeline(cb, vk::PipelineBindPoint::GRAPHICS, p.sky);
                        d.cmd_draw(cb, 3, 1, 0, 0);
                        binds.pipelines += 1;
                        binds.direct_draws += 1;
                    }
                    d.cmd_bind_pipeline(cb, vk::PipelineBindPoint::GRAPHICS, p.draw[pass as usize]);
                    let offset = (first + u64::from(local) * u64::from(MIRROR_CMDS)) * p.stride;
                    let count_at = (2 * BUCKETS + u64::from(local)) * 4;
                    if let Some(m) = p.mesh {
                        m.cmd_draw_mesh_tasks_indirect_count(cb, p.cmds, offset, p.counts, count_at, MIRROR_CMDS, p.stride as u32);
                    } else {
                        d.cmd_draw_indexed_indirect_count(cb, p.cmds, offset, p.counts, count_at, MIRROR_CMDS, p.stride as u32);
                    }
                    binds.pipelines += 1;
                    binds.push_constants += 1;
                    binds.indirect_draws += 1;
                }
            }
            d.cmd_end_rendering(cb);
            image_barrier(d, cb, color.image, vk::ImageAspectFlags::COLOR, vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL, color_write, sampled);
        }
        binds
    }
}

impl Renderer {
    /// Sets the mirror views for the coming frames (at most [`MAX_MIRRORS`]; an empty
    /// list turns them off) and how far they draw, metres. The picture sheet is made
    /// on the first call with a view; later calls allocate nothing.
    pub fn set_mirrors(&mut self, views: &[MirrorView], range_m: f32) -> Result<()> {
        let n = views.len().min(MAX_MIRRORS);
        if n > 0 && self.mirrors.color.is_none() {
            self.create_mirror_sheet()?;
        }
        self.mirrors.views[..n].copy_from_slice(&views[..n]);
        self.mirrors.n = n;
        self.mirrors.range_m = range_m;
        Ok(())
    }

    /// The picture sheet as a sampled view and its size in pixels (None before the first view is set).
    /// Its layout is the read-only one between frames.
    pub fn mirror_sheet(&self) -> Option<(vk::ImageView, [u32; 2])> {
        self.mirrors.color.as_ref().map(|c| (c.view, [self.mirrors.size.0, self.mirrors.size.1]))
    }

    /// Views drawn every frame whether or not their glass is in the camera's frustum (bit v = view v):
    /// a HUD picture of a mirror needs its view while the glass is out of sight.
    pub fn force_mirror_views(&mut self, mask: u32) {
        self.mirrors.force = mask;
    }

    /// What the mirror views drew, summed since they were first set.
    pub fn mirror_stats(&self) -> MirrorStats {
        MirrorStats { capacity: MIRROR_CMDS, sheet: self.mirrors.size, ..self.mirrors.stats }
    }

    fn create_mirror_sheet(&mut self) -> Result<()> {
        let scale = std::env::var("WTS_MIRROR_SCALE").ok().and_then(|v| v.parse::<f32>().ok()).unwrap_or(1.0).clamp(0.25, 4.0);
        let size = ((SHEET.0 as f32 * scale).round() as u32, (SHEET.1 as f32 * scale).round() as u32);
        // The sheet takes the last texture slot, which the streamed textures then leave alone.
        if self.tex.len() as u32 >= self.tex_slots {
            bail!("no texture slot left for the mirror picture");
        }
        let extent = vk::Extent3D { width: size.0, height: size.1, depth: 1 };
        let info = |format, usage| vk::ImageCreateInfo::default().image_type(vk::ImageType::TYPE_2D).format(format).extent(extent).mip_levels(1).array_layers(1).samples(vk::SampleCountFlags::TYPE_1).usage(usage);
        let color = self.ctx.image(&info(COLOR, vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED), vk::ImageAspectFlags::COLOR, "mirror color")?;
        let depth = self.ctx.image(&info(DEPTH, vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT), vk::ImageAspectFlags::DEPTH, "mirror depth")?;
        self.tex_slots -= 1;
        self.mirrors.slot = self.tex_slots;
        self.tex_write_descriptor(self.mirrors.slot, color.view);
        self.mirrors.color = Some(color);
        self.mirrors.depth = Some(depth);
        self.mirrors.size = size;
        self.mirrors.ready = false;
        Ok(())
    }

    pub(crate) fn free_mirror_sheet(&mut self) {
        for img in [self.mirrors.color.take(), self.mirrors.depth.take()].into_iter().flatten() {
            self.ctx.free_image(img);
        }
    }

    /// Picks the views to draw this frame: those whose glass is inside the camera's frustum.
    pub(crate) fn plan_mirrors(&mut self, cam: &Camera) {
        self.mirrors.drawn = 0;
        self.plan_cube();
        let m = &mut self.mirrors;
        if m.color.is_none() || m.n == 0 {
            return;
        }
        let (w, h) = (self.opts.width as f32, self.opts.height as f32);
        let view = cam.view();
        let proj = glam::camera::rh::proj::vulkan::perspective_infinite_reverse(cam.fov_y.to_radians(), w / h, cam.near);
        let planes = frustum_planes(proj * view);
        let eye = DVec3::from_array(cam.position);
        for v in 0..m.n {
            let c = (DVec3::from_array(m.views[v].face) - eye).as_vec3();
            // The first time every view is drawn, so the whole sheet holds a picture.
            if !m.ready || m.force >> v & 1 != 0 || planes.iter().all(|p| p.truncate().dot(c) + p.w >= -m.views[v].face_radius) {
                m.drawn |= 1 << v;
            }
        }
    }

    /// The mirror part of the frame's uniforms, for the views as planned.
    pub(crate) fn mirror_frame(&self, cam: &Camera, f: &mut Frame) {
        let m = &self.mirrors;
        let all = m.n;
        f.mirror_n = [all as u32, m.slot, MIRROR_CMDS, m.drawn];
        let range = if m.n == 0 || m.range_m <= 0.0 { 150.0 } else { m.range_m };
        f.mirror_view = [range, self.view.min_pixels, 0.0, 0.0];
        let eye = DVec3::from_array(cam.position);
        for v in 0..all {
            let mv = &m.views[v];
            let e = (DVec3::from_array(mv.position) - eye).as_vec3();
            let (r, u, fw) = (mv.right, mv.up, mv.forward);
            let view = Mat4::from_cols(Vec4::new(r.x, u.x, -fw.x, 0.0), Vec4::new(r.y, u.y, -fw.y, 0.0), Vec4::new(r.z, u.z, -fw.z, 0.0), Vec4::new(-r.dot(e), -u.dot(e), fw.dot(e), 1.0));
            // Off-axis, reverse-Z with the far plane at infinity, Y down (Vulkan).
            let [l, rt, b, t] = mv.tan;
            let (sx, sy) = (2.0 / (rt - l), 2.0 / (t - b));
            let proj = Mat4::from_cols(Vec4::new(sx, 0.0, 0.0, 0.0), Vec4::new(0.0, -sy, 0.0, 0.0), Vec4::new((l + rt) / (rt - l), -(b + t) / (t - b), 0.0, -1.0), Vec4::new(0.0, 0.0, mv.near, 0.0));
            let vp = proj * view;
            f.mirror_vp[v] = vp.to_cols_array_2d();
            f.mirror_inv_vp[v] = vp.inverse().to_cols_array_2d();
            for (k, p) in frustum_planes(vp).iter().enumerate() {
                f.mirror_planes[v * 5 + k] = p.to_array();
            }
            let px = m.pixels(v);
            f.mirror_eye[v] = [e.x, e.y, e.z, px.extent.height as f32 / (t - b)];
            let c = (DVec3::from_array(mv.face) - eye).as_vec3();
            f.mirror_face[v] = [c.x, c.y, c.z, face_kind(mv.driver_side, mv.small) as f32];
            let (w, h) = (m.size.0 as f32, m.size.1 as f32);
            let (x0, y0, pw, ph) = (px.offset.x as f32 / w, px.offset.y as f32 / h, px.extent.width as f32 / w, px.extent.height as f32 / h);
            f.mirror_uv[v] = [mv.uv[0] * pw, mv.uv[1] * ph, mv.uv[2] * pw + x0, mv.uv[3] * ph + y0];
            f.mirror_rect[v] = [x0 + 0.5 / w, y0 + 0.5 / h, x0 + pw - 0.5 / w, y0 + ph - 0.5 / h];
        }
    }

    /// Adds this frame's mirror counts (read back with the other counts) to the sums.
    pub(crate) fn tally_mirrors(&mut self, counts: &[u32]) {
        let m = &mut self.mirrors;
        if m.drawn == 0 {
            return;
        }
        let first = 2 * BUCKETS as usize;
        let buckets = MAX_MIRRORS * MIRROR_PASSES as usize;
        m.stats.frames += 1;
        m.stats.views += u64::from(m.drawn.count_ones());
        for &c in &counts[first..first + buckets] {
            m.stats.draws += u64::from(c.min(MIRROR_CMDS));
            m.stats.worst_bucket = m.stats.worst_bucket.max(c);
        }
        m.stats.triangles += counts[first + buckets..first + buckets + MAX_MIRRORS].iter().map(|&t| u64::from(t)).sum::<u64>();
    }
}

#[cfg(test)]
mod tests {
    use super::face_kind;

    /// A main glass must not take the round lower glass's view (the cut across the lower part of the main mirror).
    #[test]
    fn glass_kinds_keep_main_and_round_apart() {
        let kinds = [face_kind(false, false), face_kind(true, false), face_kind(false, true), face_kind(true, true)];
        assert_eq!(kinds, [0, 1, 2, 3], "the order of Material::k: far, close, far_s, close_s");
        assert!(kinds.iter().all(|k| (*k as f32) < 50.0), "below the cube mark of cull.comp");
    }
}
