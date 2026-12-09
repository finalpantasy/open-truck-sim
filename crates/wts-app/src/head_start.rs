//! The head start of a drive: the world around the start loads while the
//! renderer and the window are still being made.
//!
//! `ots play` used to do its start-up in a row on the main thread: game
//! archives, definitions, lane graph, renderer (about 1 s), window (about
//! 0.5 s), and only then the first sector load. The workers had nothing to do
//! for the first 2.5 s (docs/threads.md). Now:
//!
//! - [`renderer`] makes the renderer on its own thread from the first line of
//!   `play`, beside the reading of the game's files;
//! - [`HeadStart::begin`] runs as soon as the start position is known. It
//!   asks the loader for every sector within the load radius
//!   (`WorldLoader::prefetch`). As each package arrives (on its load job,
//!   before the streamer can see it) its drawing chunk is prepared on the
//!   workers, and for the sectors under the truck the ground is built.
//! - When the streamer later reports the sector, [`HeadStart::claim`] hands
//!   the chunk over (or notes that it is wanted, and the job hands it over
//!   when it ends), and [`HeadStart::hand_ground`] gives the ground builds to
//!   the collision world. Nothing is loaded or built twice.
//!
//! `--no-head-start` turns all of it off (for A/B timing).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use anyhow::{Context, Result};
use wts_cook::Store;
use wts_drive::{CollisionWorld, SectorCollision};
use wts_jobs::{Handle, Jobs, Priority};
use wts_render::{Renderer, SharedChunk};
use wts_stream::{SectorId, SectorIndex, StreamConfig, WorldPos};
use wts_world::{SectorPackage, WorldLoader};

use super::{Assets, Handoff, Prepared, SECTOR_SIZE, prepare};

/// Makes the renderer on its own thread. `make` is what the main thread would have called.
pub(super) fn renderer(make: impl FnOnce() -> Result<Renderer> + Send + 'static) -> Result<JoinHandle<Result<Renderer>>> {
    std::thread::Builder::new()
        .name("renderer start".into())
        .spawn(move || {
            wts_trace::init("renderer start");
            make()
        })
        .context("the renderer start thread")
}

/// The renderer [`renderer`] started.
pub(super) fn join_renderer(thread: JoinHandle<Result<Renderer>>) -> Result<Renderer> {
    thread.join().map_err(|_| anyhow::anyhow!("the renderer start thread panicked"))?
}

enum Early {
    /// The chunk is being prepared (or its package is still loading).
    Running,
    /// The streamer has reported the sector: the job hands the chunk over itself, with this generation.
    Wanted(u32),
    Done(SharedChunk),
}

pub(super) struct HeadStart {
    chunks: Mutex<HashMap<SectorId, Early>>,
    /// Sectors whose ground the start needs and whose build has not been started yet.
    ground_ids: Mutex<Vec<SectorId>>,
    ground: Mutex<Vec<(SectorId, Handle<Option<SectorCollision>>)>>,
    /// Where finished chunks go: the list `Flight::stream` takes them from.
    pub(super) prepared: Arc<Handoff<Prepared>>,
    assets: Arc<Assets>,
    store: Arc<Store>,
    jobs: Jobs,
}

impl HeadStart {
    /// Starts loading everything a camera at `eye` draws and the ground a
    /// truck at `truck` stands on. `world` only says which ground is missing.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn begin(loader: &mut WorldLoader, index: &SectorIndex, cfg: &StreamConfig, jobs: &Jobs, assets: &Arc<Assets>, store: &Arc<Store>, world: &CollisionWorld, eye: [f64; 3], truck: [f64; 3]) -> Arc<HeadStart> {
        let cam = WorldPos::new(eye[0], eye[1], eye[2]);
        let c = cam.sector();
        let reach = (cfg.load_radius / SECTOR_SIZE).ceil() as i32 + 1;
        let mut ids: Vec<SectorId> = Vec::new();
        for z in c.z - reach..=c.z + reach {
            for x in c.x - reach..=c.x + reach {
                let id = SectorId::new(x, z);
                if index.contains(id) && id.ground_distance(cam) <= cfg.load_radius {
                    ids.push(id);
                }
            }
        }
        // Nearest first, as the streamer would start them.
        ids.sort_by(|a, b| a.ground_distance(cam).total_cmp(&b.ground_distance(cam)));
        // The ground `Ground::view` asks for at the start: under the truck and 1.2 km around it.
        let mut ground_ids: Vec<SectorId> = Vec::new();
        for (dx, dz) in [(0.0, 0.0), (1200.0, 0.0), (-1200.0, 0.0), (0.0, 1200.0), (0.0, -1200.0)] {
            for id in world.missing([truck[0] + dx, truck[1], truck[2] + dz]) {
                if ids.contains(&id) && !ground_ids.contains(&id) {
                    ground_ids.push(id);
                }
            }
        }
        let head = Arc::new(HeadStart {
            chunks: Mutex::new(ids.iter().map(|id| (*id, Early::Running)).collect()),
            ground_ids: Mutex::new(ground_ids),
            ground: Mutex::new(Vec::new()),
            prepared: Handoff::new(256),
            assets: assets.clone(),
            store: store.clone(),
            jobs: jobs.clone(),
        });
        let hook = head.clone();
        loader.set_on_ready(move |pkg| hook.package_ready(pkg));
        for id in ids {
            loader.prefetch(id);
        }
        head
    }

    /// On the load job, before the streamer can see the package.
    fn package_ready(self: &Arc<Self>, pkg: &Arc<SectorPackage>) {
        let id = pkg.id;
        let ground = {
            let mut ids = self.ground_ids.lock().unwrap_or_else(|e| e.into_inner());
            ids.iter().position(|g| *g == id).map(|i| ids.swap_remove(i)).is_some()
        };
        if ground {
            // Started first: it and the chunk job below share the decoded meshes.
            let (pkg, store, pool) = (pkg.clone(), self.store.clone(), self.jobs.clone());
            let handle = self.jobs.spawn_in(Priority::Streaming, move || Some(SectorCollision::build_on(&pkg, Some(&store), Some(&pool))));
            self.ground.lock().unwrap_or_else(|e| e.into_inner()).push((id, handle));
        }
        if matches!(self.chunks.lock().unwrap_or_else(|e| e.into_inner()).get(&id), Some(Early::Running)) {
            let (me, pkg) = (self.clone(), pkg.clone());
            self.jobs.spawn_at(Priority::Streaming, "early chunk", move || {
                let chunk = prepare(&pkg, &me.assets, &me.jobs);
                let mut chunks = me.chunks.lock().unwrap_or_else(|e| e.into_inner());
                match chunks.remove(&id) {
                    Some(Early::Wanted(generation)) => {
                        drop(chunks);
                        me.prepared.list.lock().unwrap_or_else(|e| e.into_inner()).push(Prepared { id, generation, chunk });
                    }
                    Some(Early::Running) => {
                        chunks.insert(id, Early::Done(chunk));
                    }
                    // Given up (`finish`), or prepared twice: not needed.
                    _ => {}
                }
            });
        }
    }

    /// The streamer has reported `id`: true when its chunk comes from the
    /// head start (now, or when its job ends) with this generation.
    pub(super) fn claim(&self, id: SectorId, generation: u32) -> bool {
        let mut chunks = self.chunks.lock().unwrap_or_else(|e| e.into_inner());
        match chunks.remove(&id) {
            Some(Early::Done(chunk)) => {
                drop(chunks);
                self.prepared.list.lock().unwrap_or_else(|e| e.into_inner()).push(Prepared { id, generation, chunk });
                true
            }
            Some(Early::Running | Early::Wanted(_)) => {
                chunks.insert(id, Early::Wanted(generation));
                true
            }
            None => false,
        }
    }

    /// Gives the ground builds started so far to the collision world. Call it
    /// after the streamer's update and before asking for a view.
    pub(super) fn hand_ground(&self, world: &mut CollisionWorld) {
        for (id, handle) in self.ground.lock().unwrap_or_else(|e| e.into_inner()).drain(..) {
            world.adopt(id, handle);
        }
    }

    /// The start is drawn: what was prepared and never asked for is let go.
    pub(super) fn finish(&self, loader: &mut WorldLoader) {
        loader.drop_prefetched();
        self.chunks.lock().unwrap_or_else(|e| e.into_inner()).retain(|_, e| matches!(e, Early::Wanted(_)));
        self.ground_ids.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    /// Chunks still in the head start: (running or wanted, done, the done ones' mesh bytes).
    #[cfg(feature = "mem-sites")]
    pub(super) fn held(&self) -> (usize, usize, u64) {
        let chunks = self.chunks.lock().unwrap_or_else(|e| e.into_inner());
        let done: Vec<u64> = chunks.values().filter_map(|e| if let Early::Done(c) = e { Some(c.cpu_bytes()) } else { None }).collect();
        (chunks.len() - done.len(), done.len(), done.iter().sum())
    }
}
