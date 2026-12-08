//! The renderer's [`TextureSource`]: cooked textures read again from the store.
//!
//! The renderer keeps no CPU copy of a streamed texture once its mips are on the GPU (they were
//! about 3.9 GB of heap on the Barstow drive). When the texture needs other mips it asks here; one
//! thread of its own reads and decodes the blob from the mapped store and hands it back.
//! `request` and `take_ready` take a lock and copy a few words: no allocation on the frame thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use wts_cook::blob::TextureView;
use wts_cook::store::KIND_TEXTURE;
use wts_cook::{CookedTexture, Decoder, Store};
use wts_render::{TEX_READY_CAP, TextureSource};

/// Most loads asked for and not yet taken up by the thread.
const QUEUE: usize = 256;

struct Queues {
    asked: Vec<u64>,
    ready: Vec<(u64, Arc<CookedTexture>)>,
}

pub struct StoreTextures {
    store: Arc<Store>,
    q: Mutex<Queues>,
    wake: Condvar,
    stop: AtomicBool,
}

impl StoreTextures {
    /// The source and its loading thread (stops when the renderer drops the last reference).
    pub fn start(store: Arc<Store>) -> Arc<Self> {
        let me = Arc::new(StoreTextures { store, q: Mutex::new(Queues { asked: Vec::with_capacity(QUEUE), ready: Vec::with_capacity(TEX_READY_CAP) }), wake: Condvar::new(), stop: AtomicBool::new(false) });
        let weak = Arc::downgrade(&me);
        let spawned = std::thread::Builder::new().name("texture reload".into()).spawn(move || {
            let Ok(mut dec) = Decoder::new() else { return };
            let mut batch: Vec<u64> = Vec::with_capacity(QUEUE);
            loop {
                let Some(me) = weak.upgrade() else { return };
                {
                    let mut q = me.q.lock().unwrap();
                    while q.asked.is_empty() && !me.stop.load(Ordering::Relaxed) {
                        q = me.wake.wait_timeout(q, std::time::Duration::from_millis(500)).unwrap().0;
                        if Arc::strong_count(&me) == 1 {
                            return;
                        }
                    }
                    batch.append(&mut q.asked);
                }
                if me.stop.load(Ordering::Relaxed) {
                    return;
                }
                for key in batch.drain(..) {
                    wts_trace::span!("texture reload");
                    let t = me.load(key, &mut dec).unwrap_or_else(|| {
                        // An empty texture: the renderer drops the ask and keeps its current mips.
                        CookedTexture { width: 0, height: 0, format: wts_formats::texture::Format::Bc1, srgb: false, repeat: [false; 2], mips: Vec::new() }
                    });
                    // Waits for room: the renderer takes up to TEX_READY_CAP every texture pass.
                    loop {
                        let mut q = me.q.lock().unwrap();
                        if q.ready.len() < TEX_READY_CAP {
                            q.ready.push((key, Arc::new(t)));
                            break;
                        }
                        drop(q);
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                }
            }
        });
        if let Err(e) = spawned {
            eprintln!("texture reload thread not started: {e}");
        }
        me
    }

    fn load(&self, key: u64, dec: &mut Decoder) -> Option<CookedTexture> {
        let e = *self.store.find_hash(key).filter(|e| e.kind == KIND_TEXTURE)?;
        let blob = self.store.blob(&e, dec).ok()?;
        let v = TextureView::new(blob)?;
        Some(CookedTexture {
            width: v.header.width,
            height: v.header.height,
            format: v.format()?,
            srgb: v.srgb(),
            repeat: v.repeat(),
            mips: (0..v.header.mip_count as usize).map(|l| v.mip(l).to_vec()).collect(),
        })
    }
}

impl TextureSource for StoreTextures {
    fn has(&self, key: u64) -> bool {
        self.store.find_hash(key).is_some_and(|e| e.kind == KIND_TEXTURE)
    }

    fn request(&self, key: u64) -> bool {
        let mut q = self.q.lock().unwrap();
        if q.asked.len() >= QUEUE {
            return false;
        }
        q.asked.push(key);
        self.wake.notify_one();
        true
    }

    fn take_ready(&self, out: &mut Vec<(u64, Arc<CookedTexture>)>) {
        let mut q = self.q.lock().unwrap();
        let room = TEX_READY_CAP.saturating_sub(out.len()).min(q.ready.len());
        let from = q.ready.len() - room;
        out.extend(q.ready.drain(from..));
    }
}

impl Drop for StoreTextures {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.wake.notify_all();
    }
}
