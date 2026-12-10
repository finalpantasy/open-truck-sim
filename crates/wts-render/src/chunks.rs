//! Bookkeeping for streamed scene chunks: free ranges inside the shared GPU
//! arrays, and the public handle and memory report.

/// Holes the free list holds before it has to grow (the heap is touched once, at creation).
const FREE_LISTED: usize = 512;

/// Free ranges of one GPU array, in elements. First fit, neighbours merge on free.
#[derive(Debug, Default)]
pub struct Ranges {
    /// (start, length), sorted by start, never adjacent.
    free: Vec<(u32, u32)>,
    cap: u32,
}

impl Ranges {
    pub fn new(cap: u32) -> Self {
        // Room for FREE_LISTED holes up front: freeing and allocating during streaming then never grows the list.
        let mut free = Vec::with_capacity(FREE_LISTED);
        if cap > 0 {
            free.push((0, cap));
        }
        Ranges { free, cap }
    }

    pub fn cap(&self) -> u32 {
        self.cap
    }

    pub fn alloc(&mut self, n: u32) -> Option<u32> {
        if n == 0 {
            return Some(0);
        }
        let i = self.free.iter().position(|&(_, len)| len >= n)?;
        let (start, len) = self.free[i];
        if len == n {
            self.free.remove(i);
        } else {
            self.free[i] = (start + n, len - n);
        }
        Some(start)
    }

    /// Like [`Ranges::alloc`], from the end of the last free range that fits.
    /// Small long-lived blocks (shared models) go here, so they do not cut up
    /// the low part that the large per-sector blocks reuse.
    pub fn alloc_back(&mut self, n: u32) -> Option<u32> {
        if n == 0 {
            return Some(0);
        }
        let i = self.free.iter().rposition(|&(_, len)| len >= n)?;
        let (start, len) = self.free[i];
        if len == n {
            self.free.remove(i);
        } else {
            self.free[i] = (start, len - n);
        }
        Some(start + len - n)
    }

    pub fn free(&mut self, start: u32, n: u32) {
        if n == 0 {
            return;
        }
        let i = self.free.partition_point(|&(s, _)| s < start);
        debug_assert!(i == self.free.len() || start + n <= self.free[i].0, "double free");
        debug_assert!(i == 0 || self.free[i - 1].0 + self.free[i - 1].1 <= start, "double free");
        let joins_prev = i > 0 && self.free[i - 1].0 + self.free[i - 1].1 == start;
        let joins_next = i < self.free.len() && start + n == self.free[i].0;
        match (joins_prev, joins_next) {
            (true, true) => {
                self.free[i - 1].1 += n + self.free[i].1;
                self.free.remove(i);
            }
            (true, false) => self.free[i - 1].1 += n,
            (false, true) => self.free[i] = (start, n + self.free[i].1),
            (false, false) => self.free.insert(i, (start, n)),
        }
    }

    /// Adds room at the end.
    pub fn grow(&mut self, cap: u32) {
        if cap > self.cap {
            let (start, n) = (self.cap, cap - self.cap);
            self.cap = cap;
            self.free(start, n);
        }
    }

    /// True when elements `start..start + n` are all free.
    pub fn is_free(&self, start: u32, n: u32) -> bool {
        let i = self.free.partition_point(|&(s, _)| s <= start);
        i > 0 && u64::from(self.free[i - 1].0) + u64::from(self.free[i - 1].1) >= u64::from(start) + u64::from(n)
    }

    pub fn used(&self) -> u32 {
        self.cap - self.free.iter().map(|f| f.1).sum::<u32>()
    }

    /// One past the last element in use.
    pub fn high_water(&self) -> u32 {
        match self.free.last() {
            Some(&(start, len)) if start + len == self.cap => start,
            _ => self.cap,
        }
    }
}

/// A chunk added with `Renderer::add_chunk`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ChunkId {
    pub(crate) slot: u32,
    pub(crate) generation: u32,
}

/// Elements to reserve in each shared GPU array before chunks arrive, so no
/// array has to grow (a grow copies the whole array on the GPU) while streaming.
#[derive(Debug, Clone, Copy)]
pub struct ArenaReserve {
    pub vertices: u32,
    pub indices: u32,
    pub meshlets: u32,
    pub meshlet_vertices: u32,
    pub meshlet_triangles: u32,
    pub draws: u32,
    pub instances: u32,
    pub materials: u32,
}

impl Default for ArenaReserve {
    /// About 300 MB: 4M vertices, 12M indices, 128k draws.
    fn default() -> Self {
        ArenaReserve { vertices: 4 << 20, indices: 12 << 20, meshlets: 256 << 10, meshlet_vertices: 8 << 20, meshlet_triangles: 8 << 20, draws: 128 << 10, instances: 256 << 10, materials: 16 << 10 }
    }
}

impl ArenaReserve {
    pub(crate) fn as_array(&self) -> [u32; 8] {
        [self.vertices, self.indices, self.meshlets, self.meshlet_vertices, self.meshlet_triangles, self.draws, self.instances, self.materials]
    }
}

/// GPU memory held by the renderer, bytes.
#[derive(Debug, Default, Clone, Copy)]
pub struct GpuMemory {
    /// Everything the allocator has handed out (arrays at their full capacity, textures, targets).
    pub allocated: u64,
    /// Memory blocks the allocator holds from the driver.
    pub reserved: u64,
    /// Capacity of the shared scene arrays.
    pub arena_capacity: u64,
    /// The part of the scene arrays that live chunks use.
    pub arena_used: u64,
    pub texture_bytes: u64,
    pub textures: u32,
    pub chunks: u32,
}

/// What the GPU culling emitted last frame, per bucket: opaque, cut-out,
/// blended, then one per shadow cascade. Triangles are counted at the chosen
/// LOD, before per-meshlet culling.
#[derive(Debug, Default, Clone, Copy)]
pub struct FrameStats {
    pub draws: [u32; 7],
    pub triangles: [u32; 7],
}

impl FrameStats {
    pub fn camera_triangles(&self) -> u64 {
        self.triangles[..3].iter().map(|&t| u64::from(t)).sum()
    }

    pub fn shadow_triangles(&self) -> u64 {
        self.triangles[3..].iter().map(|&t| u64::from(t)).sum()
    }

    pub fn camera_draws(&self) -> u64 {
        self.draws[..3].iter().map(|&t| u64::from(t)).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_reuse_freed_space() {
        let mut r = Ranges::new(100);
        let a = r.alloc(30).unwrap();
        let b = r.alloc(30).unwrap();
        let c = r.alloc(30).unwrap();
        assert_eq!((a, b, c), (0, 30, 60));
        assert!(r.alloc(20).is_none());
        assert_eq!(r.high_water(), 90);
        r.free(b, 30);
        assert_eq!(r.used(), 60);
        assert_eq!(r.alloc(30), Some(30));
        r.free(a, 30);
        r.free(30, 30);
        r.free(c, 30);
        assert_eq!((r.used(), r.high_water()), (0, 0));
        assert_eq!(r.alloc(100), Some(0));
        r.grow(150);
        assert_eq!(r.alloc(50), Some(100));
        assert_eq!(r.high_water(), 150);
    }

    #[test]
    fn back_allocations_leave_the_front_whole() {
        let mut r = Ranges::new(100);
        assert_eq!(r.alloc_back(10), Some(90));
        assert_eq!(r.alloc_back(10), Some(80));
        assert_eq!(r.alloc(80), Some(0));
        assert!(r.alloc_back(1).is_none());
        r.free(90, 10);
        assert_eq!(r.alloc_back(4), Some(96));
        assert_eq!(r.alloc_back(0), Some(0));
    }

    #[test]
    fn empty_ranges_grow() {
        let mut r = Ranges::new(0);
        assert!(r.alloc(1).is_none());
        assert_eq!(r.alloc(0), Some(0));
        r.grow(8);
        assert_eq!(r.alloc(8), Some(0));
    }

    #[test]
    fn is_free_covers_whole_spans_only() {
        let mut r = Ranges::new(100);
        let a = r.alloc(30).unwrap();
        assert_eq!(r.alloc_back(10), Some(90));
        // Free: 30..90.
        assert!(r.is_free(30, 60) && r.is_free(40, 10) && r.is_free(89, 1));
        assert!(!r.is_free(29, 2) && !r.is_free(80, 11) && !r.is_free(0, 1) && !r.is_free(95, 1));
        r.free(a, 30);
        assert!(r.is_free(0, 90) && !r.is_free(0, 91));
    }
}
