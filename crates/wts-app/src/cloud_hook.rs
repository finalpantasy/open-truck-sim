//! Cloud shadows on the sun term, the app side (spec render-frame.md FPg; the maths is `wts_render::cloud_shadow`).
//!
//! `DayNight` hands over the layer list whenever it works the light out; every frame this advances the scroll by the real frame time,
//! reads the pictures (from the player's install, on a job once one is available) and gives the renderer the state to draw.

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::Result;
use wts_formats::vfs::Vfs;
use wts_render::Renderer;
use wts_render::cloud_shadow::{Axes, Layers, Scroll, State};
use wts_render::gpu_types::NO_TEXTURE;
use wts_render::sky::{SkyCache, texture_key};

#[derive(Default)]
pub struct CloudShadows {
    /// The `OTS_CLOUD_AXES` choice (default `xz`).
    axes: Axes,
    /// Set once the two env knobs were read.
    env_read: bool,
    /// The layer count last printed.
    logged: usize,
    layers: Layers,
    scroll: Scroll,
    /// Archive path to bindless slot (`NO_TEXTURE` once a read failed).
    slots: HashMap<String, u32>,
    loading: Vec<(String, wts_jobs::Handle<Result<Arc<wts_cook::CookedTexture>>>)>,
}

impl CloudShadows {
    /// `OTS_NO_CLOUD_SHADOW=1` draws without them (spec FPg: r_cloud_shadows 0 gives no layers and factor 1), for before-and-after runs.
    pub fn set_layers(&mut self, layers: Layers) {
        self.layers = if std::env::var_os("OTS_NO_CLOUD_SHADOW").is_some() { Layers::default() } else { layers };
        // One line per change of the layer count: vs-stock reads it to know a still is cloud-affected.
        if self.layers.list.len() != self.logged {
            self.logged = self.layers.list.len();
            eprintln!("cloud shadow layers: {}", self.logged);
        }
    }

    /// `OTS_CLOUD_PHASE_S=<seconds>` holds the scroll at the offsets stock had that many real seconds after each key first appeared (vs-stock
    /// passes the stock still's elapsed time); `OTS_CLOUD_AXES=xz|zx|xz-|zx-` picks the picture mapping (INFERRED default `xz`, spec FPc).
    fn read_env(&mut self) {
        self.env_read = true;
        if let Some(s) = std::env::var("OTS_CLOUD_PHASE_S").ok().and_then(|v| v.trim().parse::<f32>().ok()).filter(|s| s.is_finite() && *s >= 0.0) {
            self.scroll = Scroll::at_phase(s);
        }
        if let Some(a) = std::env::var("OTS_CLOUD_AXES").ok().and_then(|v| Axes::parse(v.trim())) {
            self.axes = a;
        }
    }

    /// Once per frame with the real frame time (not scaled by the game's time rate).
    pub fn frame(&mut self, r: &mut Renderer, vfs: &Arc<Vfs>, jobs: Option<&wts_jobs::Jobs>, dt: f32) {
        if !self.env_read {
            self.read_env();
        }
        self.scroll.advance(&self.layers, dt);
        let mut i = 0;
        while i < self.loading.len() {
            if self.loading[i].1.is_done() {
                let (path, read) = self.loading.swap_remove(i);
                let id = read.join().and_then(|t| r.sky_texture(texture_key(&path), &t)).unwrap_or_else(|e| {
                    eprintln!("cloud shadow: {path}: {e:#}");
                    NO_TEXTURE
                });
                self.slots.insert(path, id);
            } else {
                i += 1;
            }
        }
        let mut st = State::default();
        st.axes = self.axes;
        for (i, l) in self.layers.list.iter().take(2).enumerate() {
            let Some(path) = l.texture.as_deref().map(|p| p.trim_start_matches('/')).filter(|p| !p.is_empty()) else { continue };
            let slot = match self.slots.get(path) {
                Some(&s) => s,
                None => {
                    if !self.loading.iter().any(|l| l.0 == path) {
                        match jobs {
                            Some(jobs) => {
                                let (v, p) = (vfs.clone(), path.to_string());
                                self.loading.push((path.to_string(), jobs.spawn_in(wts_jobs::Priority::Streaming, move || SkyCache::decode(&v, &p, 512))));
                            }
                            None => {
                                let id = SkyCache::decode(vfs, path, 512).and_then(|t| r.sky_texture(texture_key(path), &t)).unwrap_or_else(|e| {
                                    eprintln!("cloud shadow: {path}: {e:#}");
                                    NO_TEXTURE
                                });
                                self.slots.insert(path.to_string(), id);
                            }
                        }
                    }
                    self.slots.get(path).copied().unwrap_or(NO_TEXTURE)
                }
            };
            st.slot[i] = slot;
            st.weight[i] = l.weight;
            st.area[i] = l.area;
            st.offset[i] = self.scroll.offset(l);
        }
        r.set_cloud_shadow(st);
    }
}
