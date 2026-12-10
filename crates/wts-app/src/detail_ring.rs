//! Small plants around the camera in streamed worlds (`ots fly`, `ots play`).
//!
//! A sector package lists where its grass tufts and small bushes grow
//! (`wts_world::detail`). The game draws them only near the camera, so this
//! keeps one mesh of the plants within their draw distance, every sprite
//! facing the camera, and builds a new one on a job each time the camera has
//! moved [`STEP`] metres or another sector's list arrives. The old mesh stays
//! until the new one is drawn, so nothing blinks.
//!
//! Costs by design: one job and one small upload per rebuild, and one boxed
//! closure plus a nine-entry list on the main thread at each rebuild (a few
//! per second while driving, none while standing). `WTS_NO_DETAIL=1` turns the
//! ring off; `WTS_PROBE_DETAIL=1` prints each rebuild.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::Result;
use glam::DVec3;
use wts_cook::blob::path_hash;
use wts_render::{ChunkId, SharedChunk, SharedMesh};
use wts_stream::{SectorId, WorldPos};
use wts_world::sector::SectorPackage;

use super::Flight;
use wts_jobs::Priority;

/// Metres the camera moves before the ring is built again. A sprite 6 m away
/// is then at most half a radian off square.
const STEP: f64 = 3.0;

struct Made {
    chunk: Option<SharedChunk>,
    sector: SectorId,
    plants: usize,
    ms: f64,
}

pub(super) struct Ring {
    on: bool,
    probe: bool,
    /// Centre and package count of the build in flight or drawn.
    built: Option<(DVec3, usize)>,
    busy: bool,
    serial: u64,
    done: Arc<Mutex<Option<Made>>>,
    chunk: Option<ChunkId>,
    /// The mesh before `chunk`, kept until `chunk` is drawn.
    old: Option<ChunkId>,
    /// Plants in the mesh drawn now, rebuilds so far, and the slowest job.
    pub plants: usize,
    pub builds: u32,
    pub worst_ms: f64,
}

impl Ring {
    pub(super) fn new() -> Self {
        Ring {
            on: std::env::var_os("WTS_NO_DETAIL").is_none(),
            probe: std::env::var_os("WTS_PROBE_DETAIL").is_some(),
            built: None,
            busy: false,
            serial: 0,
            done: Arc::new(Mutex::new(None)),
            chunk: None,
            old: None,
            plants: 0,
            builds: 0,
            worst_ms: 0.0,
        }
    }
}

impl Flight {
    /// One step of the plant ring; called from `stream`.
    pub(super) fn detail_ring(&mut self, cam: WorldPos) -> Result<()> {
        if !self.ring.on {
            return Ok(());
        }
        wts_trace::span!("detail ring step");
        if let (Some(new), Some(old)) = (self.ring.chunk, self.ring.old)
            && (self.renderer.chunk_ready(new) || self.renderer.chunk_failed(new)) {
                self.renderer.remove_chunk(old);
                self.ring.old = None;
            }
        if self.ring.busy {
            let made = self.ring.done.try_lock().ok().and_then(|mut d| d.take());
            if let Some(m) = made {
                self.ring.busy = false;
                // A mesh that never got drawn gives way; the one on screen stays as `old`.
                match (self.ring.old, self.ring.chunk.take()) {
                    (Some(_), Some(unseen)) => {
                        self.renderer.remove_chunk(unseen);
                    }
                    (None, seen) => self.ring.old = seen,
                    (Some(_), None) => {}
                }
                match m.chunk {
                    Some(c) => self.ring.chunk = Some(self.renderer.add_chunk_shared(m.sector, c)?),
                    None => {
                        if let Some(o) = self.ring.old.take() {
                            self.renderer.remove_chunk(o);
                        }
                    }
                }
                self.ring.plants = m.plants;
                self.ring.builds += 1;
                self.ring.worst_ms = self.ring.worst_ms.max(m.ms);
            }
            return Ok(());
        }
        let home = cam.sector();
        let near = |id: &SectorId| (id.x - home.x).abs() <= 1 && (id.z - home.z).abs() <= 1;
        let loaded = (-1..=1).flat_map(|dz| (-1..=1).map(move |dx| SectorId::new(home.x + dx, home.z + dz))).filter(|id| near(id) && self.loader.package(*id).is_some()).count();
        if self.ring.built.is_some_and(|(at, n)| n == loaded && (at.x - cam.0.x).hypot(at.z - cam.0.z) < STEP) {
            return Ok(());
        }
        self.ring.built = Some((cam.0, loaded));
        let pkgs: Vec<Arc<SectorPackage>> =
            (-1..=1).flat_map(|dz| (-1..=1).map(move |dx| SectorId::new(home.x + dx, home.z + dz))).filter_map(|id| self.loader.package(id).cloned()).filter(|p| !p.detail.plants.is_empty()).collect();
        if pkgs.is_empty() && self.ring.chunk.is_none() {
            return Ok(());
        }
        self.ring.busy = true;
        self.ring.serial += 1;
        let (assets, done, serial, centre, probe) = (self.assets.clone(), self.ring.done.clone(), self.ring.serial, cam.0, self.ring.probe);
        self.jobs.spawn_at(Priority::Streaming, "detail ring", move || {
            let t = Instant::now();
            let sets: Vec<(DVec3, &wts_world::detail::DetailSet)> = pkgs.iter().map(|p| (DVec3::from(p.origin), &p.detail)).collect();
            let mut plants = 0;
            let chunk = wts_world::detail::ring(&sets, centre).map(|(mesh, names, n)| {
                plants = n;
                let materials = assets.materials(&names, None);
                let mut chunk = SharedChunk::new(vec![SharedMesh { key: path_hash(&format!("/detail-ring/{serial}")), data: Arc::new(mesh) }], materials, 1, names.len());
                let o = centre - home.origin();
                let instance = chunk.instance([o.x as f32, o.y as f32, o.z as f32], [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);
                for s in 0..names.len() as u32 {
                    chunk.draw(0, s, instance, s);
                }
                chunk
            });
            let ms = t.elapsed().as_secs_f64() * 1e3;
            if probe {
                let per: Vec<String> = pkgs.iter().map(|p| format!("{},{}: {}", p.id.x, p.id.z, p.detail.plants.len())).collect();
                eprintln!("detail ring {serial}: {plants} plants in {ms:.2} ms; plants per sector [{}]", per.join("; "));
            }
            *done.lock().unwrap_or_else(|e| e.into_inner()) = Some(Made { chunk, sector: home, plants, ms });
        });
        Ok(())
    }
}
