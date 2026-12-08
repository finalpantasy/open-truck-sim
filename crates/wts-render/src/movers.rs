//! A second set of moving instances (traffic vehicles, lit signal lenses)
//! beside the one moving object of `dynamic.rs`.
//!
//! It is a [`SharedChunk`] too. What differs from the moving object: every
//! instance has its own pose, set by the caller each frame relative to one
//! 64-bit origin ([`Renderer::set_movers_origin`], kept near the camera), and
//! an instance that is not shown gets a zero basis, which draws nothing.
//!
//! Nothing here allocates per frame.

use anyhow::{Result, bail};
use ash::vk;
use glam::{DVec3, Mat3, Vec3};
use gpu_allocator::MemoryLocation;
use wts_stream::SectorId;

use crate::chunks::ChunkId;
use crate::ctx::Buf;
use crate::gpu_types::Instance;
use crate::shared::SharedChunk;
use crate::{A_INST, Camera, ELEM, Renderer};

/// Most instances of the set (32 vehicles of up to 24 parts, and the lenses of a town's signals).
pub const MAX_MOVER_INSTANCES: usize = 2048;

/// Sets of moving instances: 0 is traffic and lit lenses, 1 is trains and crossing gates.
pub const MOVER_SETS: usize = 2;

pub(crate) struct Set {
    chunk: Option<ChunkId>,
    /// A chunk that will replace `chunk` once it is on the GPU ([`Renderer::replace_movers_in`]).
    pending: Option<ChunkId>,
    buf: Option<Buf>,
    /// Position relative to the origin, largest scale, basis columns.
    locals: Vec<(Vec3, f32, Mat3)>,
    origin: DVec3,
}

impl Default for Set {
    fn default() -> Self {
        Set { chunk: None, pending: None, buf: None, locals: Vec::new(), origin: DVec3::ZERO }
    }
}

#[derive(Default)]
pub(crate) struct Movers {
    sets: [Set; MOVER_SETS],
}

impl Renderer {
    /// Adds the set. All instances start hidden. One chunk per set.
    pub fn add_movers(&mut self, chunk: SharedChunk) -> Result<ChunkId> {
        self.add_movers_in(0, chunk)
    }

    pub fn add_movers_in(&mut self, set: usize, chunk: SharedChunk) -> Result<ChunkId> {
        if self.movers.sets[set].chunk.is_some() {
            bail!("there is a set of moving instances already");
        }
        let n = chunk.flat.instances.len();
        if n > MAX_MOVER_INSTANCES {
            bail!("the moving set has at most {MAX_MOVER_INSTANCES} instances, got {n}");
        }
        self.movers.sets[set].locals = chunk.flat.instances.iter().map(|i| (Vec3::ZERO, i.hi[3], Mat3::ZERO)).collect();
        if self.movers.sets[set].buf.is_none() {
            let buf = self.ctx.buffer(MAX_MOVER_INSTANCES as u64 * ELEM[A_INST], vk::BufferUsageFlags::TRANSFER_SRC, MemoryLocation::CpuToGpu, "mover instances")?;
            self.movers.sets[set].buf = Some(buf);
        }
        let id = self.add_chunk_shared(SectorId::new(0, 0), chunk)?;
        self.movers.sets[set].chunk = Some(id);
        Ok(id)
    }

    /// Queues `chunk` to replace the set's chunk without a gap: the old one keeps drawing until the new one is on the
    /// GPU and [`Self::swap_movers_in`] is called. Build its instances with a zero basis so it draws nothing before
    /// the swap. With no chunk in the set it is added at once. A replacement still queued is dropped.
    pub fn replace_movers_in(&mut self, set: usize, chunk: SharedChunk) -> Result<()> {
        if self.movers.sets[set].chunk.is_none() {
            return self.add_movers_in(set, chunk).map(|_| ());
        }
        let n = chunk.flat.instances.len();
        if n > MAX_MOVER_INSTANCES {
            bail!("the moving set has at most {MAX_MOVER_INSTANCES} instances, got {n}");
        }
        if let Some(old) = self.movers.sets[set].pending.take() {
            self.remove_chunk(old);
        }
        let id = self.add_chunk_shared(SectorId::new(0, 0), chunk)?;
        self.movers.sets[set].pending = Some(id);
        Ok(())
    }

    /// When the queued replacement is ready: removes the old chunk, makes the new one the set's (all its instances
    /// hidden) and returns true. From then on instance indices refer to the new chunk. No allocation past the first
    /// set (the instance list keeps its capacity).
    pub fn swap_movers_in(&mut self, set: usize) -> bool {
        let Some(id) = self.movers.sets[set].pending else { return false };
        if !self.chunk_ready(id) {
            return false;
        }
        let n = self.chunks.get(id.slot as usize).and_then(|c| c.as_ref()).map_or(0, |c| c.ranges[A_INST].1 as usize);
        if let Some(old) = self.movers.sets[set].chunk.replace(id) {
            self.remove_chunk(old);
        }
        let s = &mut self.movers.sets[set];
        s.pending = None;
        s.locals.clear();
        s.locals.resize(n, (Vec3::ZERO, 0.0, Mat3::ZERO));
        true
    }

    pub fn remove_movers(&mut self) {
        self.remove_movers_in(0);
    }

    pub fn remove_movers_in(&mut self, set: usize) {
        if let Some(id) = self.movers.sets[set].pending.take() {
            self.remove_chunk(id);
        }
        if let Some(id) = self.movers.sets[set].chunk.take() {
            self.remove_chunk(id);
        }
        if let Some(b) = self.movers.sets[set].buf.take() {
            self.deferred.push(b);
        }
        self.movers.sets[set].locals.clear();
    }

    /// World position the instances' positions are relative to.
    pub fn set_movers_origin(&mut self, origin: [f64; 3]) {
        self.set_movers_origin_in(0, origin);
    }

    pub fn set_movers_origin_in(&mut self, set: usize, origin: [f64; 3]) {
        self.movers.sets[set].origin = DVec3::from_array(origin);
    }

    pub fn movers_origin(&self) -> [f64; 3] {
        self.movers.sets[0].origin.to_array()
    }

    /// Places one instance: position relative to the origin and basis columns.
    pub fn set_mover(&mut self, index: usize, local: Vec3, basis: Mat3) {
        self.set_mover_in(0, index, local, basis);
    }

    pub fn set_mover_in(&mut self, set: usize, index: usize, local: Vec3, basis: Mat3) {
        if let Some(l) = self.movers.sets[set].locals.get_mut(index) {
            l.0 = local;
            l.1 = basis.x_axis.length().max(basis.y_axis.length()).max(basis.z_axis.length());
            l.2 = basis;
        }
    }

    /// Takes one instance out of the picture.
    pub fn hide_mover(&mut self, index: usize) {
        self.hide_mover_in(0, index);
    }

    pub fn hide_mover_in(&mut self, set: usize, index: usize) {
        if let Some(l) = self.movers.sets[set].locals.get_mut(index) {
            l.2 = Mat3::ZERO;
        }
    }

    pub(crate) fn record_movers(&mut self) {
        for set in 0..MOVER_SETS {
            self.record_set(set);
        }
    }

    fn record_set(&mut self, set: usize) {
        let Some(id) = self.movers.sets[set].chunk else { return };
        let Some(c) = self.chunks.get(id.slot as usize).and_then(|c| c.as_ref()).filter(|c| c.generation == id.generation) else { return };
        if c.ready_seq > self.done_seq {
            return;
        }
        let (slot, first, count) = (id.slot, c.ranges[A_INST].0, c.ranges[A_INST].1);
        let n = (count as usize).min(self.movers.sets[set].locals.len());
        let s = &mut self.movers.sets[set];
        let (Some(buf), true) = (s.buf.as_mut(), n > 0) else { return };
        let out: &mut [Instance] = bytemuck::cast_slice_mut(&mut buf.mapped()[..n * ELEM[A_INST] as usize]);
        for (o, (p, scale, b)) in out.iter_mut().zip(&s.locals) {
            *o = Instance {
                hi: [p.x, p.y, p.z, *scale],
                lo: [0.0, 0.0, 0.0, (slot + 1) as f32],
                c0: [b.x_axis.x, b.x_axis.y, b.x_axis.z, 0.0],
                c1: [b.y_axis.x, b.y_axis.y, b.y_axis.z, 0.0],
                c2: [b.z_axis.x, b.z_axis.y, b.z_axis.z, 0.0],
            };
        }
        let region = [vk::BufferCopy::default().dst_offset(u64::from(first) * ELEM[A_INST]).size(n as u64 * ELEM[A_INST])];
        let src = self.movers.sets[set].buf.as_ref().map(|b| b.buf);
        if let Some(src) = src {
            unsafe { self.ctx.device.cmd_copy_buffer(self.cb, src, self.arenas[A_INST].buf.buf, &region) };
        }
    }

    pub(crate) fn write_movers_offset(&mut self, cam: &Camera) {
        for set in 0..MOVER_SETS {
            let Some(id) = self.movers.sets[set].chunk else { continue };
            let o = (self.movers.sets[set].origin - DVec3::from_array(cam.position)).as_vec3();
            let at = id.slot as usize * 16;
            let Some(out) = self.chunk_buf.mapped().get_mut(at..at + 16) else { continue };
            let out: &mut [f32; 4] = bytemuck::from_bytes_mut(out);
            if out[3] != 0.0 {
                *out = [o.x, o.y, o.z, 1.0];
            }
        }
    }
}
