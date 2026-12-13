//! Headless Vulkan renderer.
//!
//! - **Bindless:** one descriptor set holds every buffer and a variable-size
//!   array of all textures; materials index into it.
//! - **GPU-driven:** a compute pass culls every draw item against the frustum
//!   and the view distance, picks its LOD from projected error, and writes
//!   indirect commands per material bucket (opaque, cut-out, blended). The
//!   draws use the counts it wrote (`vkCmdDrawIndexedIndirectCount`, or with
//!   mesh shaders `vkCmdDrawMeshTasksIndirectCountEXT`, where a task shader
//!   also culls each meshlet).
//! - **Streamed chunks:** the scene lives in shared GPU arrays ("arenas") with
//!   free-range lists. [`Renderer::add_chunk`] places one sector's meshes,
//!   instances and materials into free ranges and queues its bytes; every
//!   frame copies a bounded slice of the queue through one staging buffer, and
//!   the chunk appears when its last slice has landed.
//!   [`Renderer::remove_chunk`] gives the ranges and textures back for reuse.
//!   Nothing is rebuilt and no frame waits for an upload.
//! - **Camera-relative:** positions are 64-bit on the CPU. A chunk stores
//!   sector-local 32-bit positions; its offset from the camera is computed in
//!   64-bit every frame (`wts_stream::to_render_space`) and passed as 32-bit.
//!   The whole-scene path (`set_scene`) stores each instance origin as two
//!   32-bit halves and subtracts the camera's halves in the shader. Either
//!   way precision does not depend on the distance from the map origin.
//! - **View distance:** one step ([`ViewDistance`]) sets the object, shadow and
//!   vegetation distances together.
//! - Reverse-Z depth with an infinite far plane.
//!
//! A frame records about forty commands and allocates nothing.

pub mod chunks;
pub mod cloud_shadow;
mod compact;
mod contact_shadows;
pub mod ctx;
mod cube;
pub mod daylight;
pub mod dynamic;
pub mod glass_drops;
pub mod gpu_types;
pub mod meter;
pub mod mirrors;
pub mod movers;
pub mod occlusion;
pub mod overlay;
pub mod present;
pub mod rain_streaks;
pub mod scene;
pub mod shadows;
pub mod shared;
pub mod sky;
pub mod sparse;
mod ssao;
pub mod timing;
pub mod tone;
pub mod view;
pub mod vram;
pub mod weather;

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Result, bail};
use ash::vk;
use glam::{DVec3, Vec3, Vec4};
use gpu_allocator::MemoryLocation;
use wts_cook::CookedTexture;
use wts_formats::texture::Format;

use crate::chunks::Ranges;
pub use crate::chunks::{ArenaReserve, ChunkId, FrameStats, GpuMemory};
use crate::ctx::{Buf, Ctx, Img, Wants};
pub use crate::gpu_types::MAX_MIRRORS;
use crate::gpu_types::{Frame, MAX_CHUNKS, NO_TEXTURE, split};
pub use crate::mirrors::{MirrorStats, MirrorView};
pub use crate::occlusion::{HiddenReport, Tally};
use crate::scene::Flat;
pub use crate::shadows::{ShadowConfig, ShadowMode};
pub use crate::shared::{
    BendCurve, BentDraw, Garbage, MeshData, SharedChunk, SharedMaterial, SharedMesh, SharedShading,
    SharedTexture, TEX_READY_CAP, TextureSource, TextureStats,
};
use crate::shared::{Incoming, MatEntry, MeshEntry, Outgoing};
pub use crate::timing::{BAND_EDGES_M, BandClass, BindCounts, MeasureBand, PassTimes};
pub use crate::view::{CASCADE_FAR, CASCADE_FAR_CLOSE, ViewDistance, ViewParams};
pub use wts_stream::{SectorId, WorldPos};

macro_rules! spv {
    ($name:literal) => {
        include_bytes!(concat!(env!("OUT_DIR"), "/", $name, ".spv"))
    };
}

/// SPIR-V of the two measuring-only compute shaders: draw records, culling with the hidden mask.
fn measure_spirv() -> (&'static [u8], &'static [u8]) {
    (spv!("occl.comp"), spv!("cull_mask.comp"))
}

/// SPIR-V of the culling steps (compact.rs): decide, prefix inside blocks, prefix over blocks, emit.
fn compact_spirv() -> [&'static [u8]; 4] {
    [
        spv!("cull.comp"),
        spv!("prefix.comp"),
        spv!("prefix_top.comp"),
        spv!("emit.comp"),
    ]
}

const COLOR: vk::Format = vk::Format::R8G8B8A8_SRGB;
const DEPTH: vk::Format = vk::Format::D32_SFLOAT;
/// Depth bias of the blended pass (unchanged from before; the decals' own pull is in the vertex
/// stage, common.glsl `view_clip_mat`, docs/road-paint.md). Reverse-Z: positive is closer.
const DECAL_BIAS: f32 = 4.0;
const DECAL_SLOPE: f32 = 1.0;
/// Camera passes: opaque, cut-out, blended.
const CAMERA_BUCKETS: u32 = 3;
/// Sun-shadow cascades, one command bucket each (after the camera buckets).
const CASCADES: u32 = 4;
const BUCKETS: u64 = (CAMERA_BUCKETS + CASCADES) as u64;
/// Half depth of the shadow boxes along the sun direction, metres.
const SHADOW_DEPTH: f32 = 1500.0;
/// The far shadow view (render-frame spec section 3): 100 to 2000 m in one 4096 map, the right half of
/// the atlas. It is view 4 when sampling and is drawn through the last cascade's command bucket.
const FAR_VIEW: usize = 4;
const FAR_RANGE: [f32; 2] = [100.0, 2000.0];
const FAR_DEPTH: f32 = 2500.0;
/// Bit of `cascade_mask` set when the last cascade bucket draws the far view this frame.
const FAR_BIT: u32 = 1 << 4;
/// Timestamps: frame start, after uploads + cull, after shadows, after opaque + cut-out + sky, after blend.
const STAMPS: u32 = 6;

/// The shared scene arrays.
const A_VERT: usize = 0;
const A_INDEX: usize = 1;
const A_MESHLET: usize = 2;
const A_MVERT: usize = 3;
const A_MTRI: usize = 4;
const A_DRAW: usize = 5;
const A_INST: usize = 6;
const A_MAT: usize = 7;
/// Bytes per element.
const ELEM: [u64; 8] = [24, 4, 48, 4, 4, 128, 80, 80];
/// Vertices in one page of the vertex array: the most one storage buffer binding spans, held
/// to whole 64 KiB (4 GiB - 64 KiB at 24 bytes each). `VERT_PAGE` in `shaders/common.glsl`
/// is the same number.
const VERT_PAGE: u32 = 178_954_240;
/// Pages of the vertex array (binding 4 is an array of this many).
const VERT_PAGES: u32 = 2;
const ARENA_NAME: [&str; 8] = [
    "vertices",
    "indices",
    "meshlets",
    "meshlet vertices",
    "meshlet triangles",
    "draws",
    "instances",
    "materials",
];
/// Descriptor binding of each array (the index array is bound as an index buffer only).
const ARENA_BINDING: [Option<u32>; 8] = [
    Some(4),
    None,
    Some(5),
    Some(6),
    Some(7),
    Some(1),
    Some(2),
    Some(3),
];
/// Upload order: draws last, so a draw item never points at data that is not there yet.
const UPLOAD_ORDER: [usize; 8] = [
    A_VERT, A_INDEX, A_MESHLET, A_MVERT, A_MTRI, A_MAT, A_INST, A_DRAW,
];
/// Texture slots in the bindless array (fewer when the device allows fewer).
const TEX_SLOTS_MAX: u32 = 16384;
/// The staging buffer. One frame copies at most `RenderConfig::upload_bytes_per_frame` of it.
const STAGING: u64 = 8 << 20;
/// The staging buffer of [`Renderer::flush_uploads`] (loading screens): each batch is one submit
/// and one wait for the GPU, and through the 8 MiB buffer a start-up of a few gigabytes was
/// several hundred such round trips in a row on the main thread (docs/threads.md). Made at the
/// first flush that has something to copy, freed when the next frame is drawn.
const FLUSH_STAGING: u64 = 256 << 20;
/// Frames between sweeps for unused sparse-array pages, and the unused pages each array keeps.
const TRIM_FRAMES: u64 = 256;
const TRIM_KEEP: usize = 2;
/// A job that belongs to no chunk (a shared texture).
const NO_CHUNK: u32 = u32::MAX;

#[derive(Debug, Clone, Copy)]
pub struct Camera {
    pub position: [f64; 3],
    /// Degrees; 0 looks north (-Z), 90 east (+X).
    pub yaw: f64,
    /// Degrees down.
    pub pitch: f64,
    /// Vertical field of view, degrees.
    pub fov_y: f32,
    pub near: f32,
    /// Degrees about the view direction; positive tilts the top of the picture toward the viewer's right (cameras-complete 4.7
    /// horizon lock leaves a residual roll). 0 keeps the horizon level.
    pub roll: f64,
}

impl Camera {
    /// Up vector of the view: world up, rolled about the view direction by `roll`.
    pub fn up(&self) -> DVec3 {
        let f = self.forward();
        let y = self.yaw.to_radians();
        let right = DVec3::new(y.cos(), 0.0, y.sin());
        let up = right.cross(f).normalize_or(DVec3::Y);
        if self.roll == 0.0 {
            return up;
        }
        let r = self.roll.to_radians();
        up * r.cos() + right * r.sin()
    }
    /// View matrix at the origin (positions are made camera-relative by the caller).
    pub fn view(&self) -> glam::Mat4 {
        glam::camera::rh::view::look_to_mat4(
            Vec3::ZERO,
            self.forward().as_vec3(),
            self.up().as_vec3(),
        )
    }
    pub fn forward(&self) -> DVec3 {
        let (y, p) = (self.yaw.to_radians(), self.pitch.to_radians());
        DVec3::new(y.sin() * p.cos(), -p.sin(), -y.cos() * p.cos())
    }
}

#[derive(Debug, Clone)]
pub struct Options {
    pub width: u32,
    pub height: u32,
    /// Supersampling factor per axis (the picture is rendered this much
    /// larger and box-filtered down on readback).
    pub supersample: u32,
    pub mesh_shaders: Option<bool>,
    /// LOD switch: largest allowed projected error, pixels.
    pub lod_pixels: f32,
}

/// Settings beside [`Options`]: view distance and streaming.
#[derive(Debug, Clone)]
pub struct RenderConfig {
    /// The view-distance step. Default: env `WTS_VIEW=0..4`, else `Medium`.
    pub view: ViewDistance,
    /// Chunk bytes copied to the GPU per frame (at most the 8 MiB staging buffer).
    pub upload_bytes_per_frame: u64,
    /// Scene array capacity to set aside before chunks arrive. `None` grows the
    /// arrays on demand (each grow copies the array once on the GPU).
    pub reserve: Option<ArenaReserve>,
    /// GPU memory for streamed textures, bytes. `None` follows the view step
    /// ([`ViewDistance::texture_budget`]).
    pub texture_budget: Option<u64>,
    /// Milliseconds per frame for taking shared chunks in and out (mesh,
    /// material and texture bookkeeping on the render thread).
    pub stream_ms_per_frame: f32,
    /// Keep spent upload payloads for [`Renderer::take_garbage`], so the caller
    /// frees them off the render thread. Off: they are freed in place.
    pub defer_drops: bool,
    /// Sun-shadow quality, resolution, and contact-shadow configuration.
    pub shadow: ShadowConfig,
}

impl Default for RenderConfig {
    fn default() -> Self {
        RenderConfig {
            view: ViewDistance::from_env().unwrap_or_default(),
            upload_bytes_per_frame: 2 << 20,
            reserve: None,
            texture_budget: None,
            stream_ms_per_frame: 0.5,
            defer_drops: false,
            shadow: ShadowConfig::from_env(),
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct GpuTimes {
    /// Upload copies and culling.
    pub cull_ms: f64,
    pub shadow_ms: f64,
    /// The mirror views (0 when none is drawn).
    pub mirror_ms: f64,
    pub opaque_ms: f64,
    pub blend_ms: f64,
    pub total_ms: f64,
    /// Render-thread time of the frame without the wait for the GPU.
    pub cpu_ms: f64,
    /// The part of `cpu_ms` spent copying upload slices into the staging buffer
    /// and taking shared chunks in and out.
    pub upload_ms: f64,
}

#[derive(Debug, Default, Clone)]
pub struct SceneInfo {
    pub draws: usize,
    pub instances: usize,
    pub vertices: usize,
    pub triangles: usize,
    pub meshlets: usize,
    pub textures: usize,
    pub texture_bytes: u64,
    pub geometry_bytes: u64,
    pub missing_textures: usize,
    pub dropped_textures: usize,
    pub hidden_draws: usize,
    pub vegetation_draws: usize,
}

struct Pipes {
    layout: vk::PipelineLayout,
    set_layout: vk::DescriptorSetLayout,
    sky: vk::Pipeline,
    /// Lamp flares: additive quads, depth tested, after everything else.
    flare: vk::Pipeline,
    /// Falling rain streaks: alpha-blended quads, depth tested, before flares.
    rain: vk::Pipeline,
    /// Windshield raindrops: alpha-blended quads on glass panes, before flares.
    glass_drops: vk::Pipeline,
    shadow: vk::Pipeline,
    /// Depth only, for cut-out materials in the camera view.
    prepass: vk::Pipeline,
    /// opaque, cut-out, blended, cut-out after the depth pre-pass
    draw: [vk::Pipeline; 4],
    /// The vehicle cube's faces (cube.rs): opaque, cut-out, blended and the sky, into an HDR float
    /// target, colour left scene-linear (`HDR_OUT` in common.glsl).
    cube_draw: [vk::Pipeline; 3],
    cube_sky: vk::Pipeline,
    /// The SSAO pre-pass (ssao.rs): depth and the shading normal, opaque and cut-out draws.
    ao_pre: vk::Pipeline,
}

struct Arena {
    /// For a sparse array: the buffer handle only (`sparse` owns it and its memory).
    buf: Buf,
    ranges: Ranges,
    sparse: Option<sparse::SparseBuf>,
}

struct TexEntry {
    img: Img,
    refs: u32,
    /// Bytes of the mips on the GPU.
    bytes: u64,
    /// The cooked texture: the source for mips streamed in later. For a
    /// whole-scene texture its address is also the key in `tex_ids`.
    tex: Arc<CookedTexture>,
    key: u64,
    /// Bytes of the full mip chain.
    full: u64,
    /// First mip level on the GPU.
    base: u32,
    /// The coarsest first level allowed (the top mip stays at least 32 texels).
    max_base: u32,
    /// Whole-scene textures stay at full size.
    pinned: bool,
    /// Ground distance of the nearest chunk using it, metres.
    dist: f32,
    /// Sequence number of its newest upload job.
    seq: u64,
    /// A replacement image with another first mip, being uploaded: image, first level, bytes.
    pending: Option<(Img, u32, u64)>,
    /// For a texture the [`shared::TextureSource`] can load again: the same texture without its
    /// pixels. After each upload `tex` becomes this, so the CPU holds no copy of resident mips.
    shell: Option<Arc<CookedTexture>>,
    /// A load from the source is under way; its mips go up from this first level.
    want: Option<u32>,
}

struct Chunk {
    generation: u32,
    /// `None` for the whole scene of `set_scene`.
    sector: Option<SectorId>,
    /// (first element, count) in each arena.
    ranges: [(u32, u32); 8],
    textures: Vec<u32>,
    /// Shared meshes and materials it holds a reference to (registry slots).
    meshes: Vec<u32>,
    mats: Vec<u32>,
    /// Per mesh of the chunk: first element in the five geometry arrays.
    bases: Vec<[u32; 5]>,
    /// Per material of the chunk: its element in the material array.
    mat_index: Vec<u32>,
    /// Visible once every upload job up to this one is done.
    ready_seq: u64,
    visible: bool,
    info: SceneInfo,
}

enum JobKind {
    Buffer {
        arena: usize,
        dst: u64,
        data: Arc<Flat>,
        done: u64,
    },
    /// Mips `base..` of `tex` into `image`. `swap`: the image replaces the slot's current one when done.
    Tex {
        slot: u32,
        tex: Arc<CookedTexture>,
        image: vk::Image,
        base: u32,
        mip: u32,
        row: u32,
        started: bool,
        swap: bool,
    },
    /// A shared mesh: its five arrays one after another.
    Mesh { slot: u32, part: u32, done: u64 },
    /// A shared material (one element).
    Mat { slot: u32 },
    /// A shared chunk's instances, tagged with the chunk slot while copied.
    Inst {
        chunk: u32,
        data: Arc<Flat>,
        done: u32,
    },
    /// A shared chunk's draws, pointed at the shared arrays while copied.
    Draws {
        chunk: u32,
        data: Arc<Flat>,
        done: u32,
    },
    /// A cancelled job: skipped when it reaches the front.
    Cancelled,
}

struct Job {
    seq: u64,
    chunk: u32,
    bytes: u64,
    kind: JobKind,
}

/// One shadow cascade as it was last drawn, in world terms, so it can be
/// sampled from a later camera position.
#[derive(Default, Clone, Copy)]
struct Casc {
    anchor: DVec3,
    /// Box centre on the light's right and up axes and along the light, relative to `anchor`.
    sx: f64,
    sy: f64,
    sz: f64,
    r: f32,
    texel: f32,
    /// Half depth along the sun direction, metres.
    depth: f32,
}

pub struct Renderer {
    ctx: Ctx,
    opts: Options,
    config: RenderConfig,
    view: ViewParams,
    pipes: Pipes,
    sampler: vk::Sampler,
    shadow_sampler: vk::Sampler,
    shadow_raw_sampler: vk::Sampler,
    shadow_cfg: ShadowConfig,
    color: Img,
    depth: Img,
    shadow: Img,
    /// The atlas has been drawn once (its layout is "read only" between frames).
    shadow_ready: bool,
    /// Unit vector towards the sun.
    sun: Vec3,
    /// Light of the time of day; `None` is the fixed 1:00 pm frame.
    daylight: Option<daylight::Daylight>,
    /// Weather state (wetness, rain streaks, overcast shadow scale).
    weather: weather::WeatherState,
    rain_streaks: rain_streaks::RainStreaks,
    /// Headlights.
    spots: [daylight::SpotLight; 2],
    /// Map lights (street lamps), nearest first; see `set_map_lights`.
    map_lights: Box<[daylight::MapLight; gpu_types::MAX_LAMPS]>,
    /// Falloff flags of each map light (`daylight::StockLamp::flags`).
    map_flags: Box<[u32; gpu_types::MAX_LAMPS]>,
    map_light_n: u32,
    /// Lights of the moving vehicles' lamps; see `set_vehicle_lights`. They take the first lamp slots.
    vehicle_lights: [daylight::MapLight; gpu_types::MAX_VEHICLE_LIGHTS],
    vehicle_light_n: u32,
    /// Flare quads of the coming frames; see `set_flares`.
    flares: Vec<daylight::Flare>,
    /// Windshield raindrops (`glass_drops.rs`): count in `glass_drop_buf`.
    glass_drop_n: u32,
    glass_drop_buf: Buf,
    /// See `set_lamps`.
    lamps: [f32; 4],
    /// See `set_lamp_signals`.
    signals: [f32; 4],
    /// See `set_dash_colors`.
    dash: [[f32; 4]; 8],
    readback: Buf,
    /// The light meter and the exposure of the frame last handed to the GPU (meter.rs).
    meter: meter::Meter,
    exposure_used: f32,
    /// Stops of the applied exposure scale after the last frame (exposure.md section 3 step 6: S0 of the next), and its clock.
    adapt_stops: Option<f32>,
    adapt_last: Instant,
    /// Exposure bounds, adaptation speeds and saturation for the fixed 1:00 pm frame, when given.
    fixed_grade: Option<daylight::Grade>,
    frame_ubo: Buf,
    queries: vk::QueryPool,
    cb: vk::CommandBuffer,
    fence: vk::Fence,
    mesh: bool,
    /// Cut-outs get a depth pre-pass (env `WTS_PREPASS`).
    prepass: bool,
    /// Far shadow cascades take turns (env `WTS_SHADOW_STAGGER`).
    stagger: bool,

    arenas: [Arena; 8],
    cmds: Buf,
    counts: Buf,
    /// Host copy of `counts` after each frame.
    stats_buf: Buf,
    /// One vec4 per chunk slot: offset from the camera, visible flag.
    chunk_buf: Buf,
    staging: Buf,
    /// See [`FLUSH_STAGING`].
    flush_staging: Option<Buf>,
    pool: vk::DescriptorPool,
    set: vk::DescriptorSet,

    tex: Vec<Option<TexEntry>>,
    tex_free: Vec<u32>,
    tex_ids: HashMap<u64, u32>,
    tex_slots: u32,
    tex_bytes: u64,
    dropped_textures: usize,
    /// Slots whose replacement image is uploaded and takes over before the next frame.
    tex_swaps: Vec<u32>,
    /// Mip levels dropped everywhere to stay inside the texture budget.
    tex_bias: u32,
    tex_restreams: u64,
    /// Where dropped texture pixels are read again, and its finished loads.
    tex_source: Option<Arc<dyn shared::TextureSource>>,
    tex_ready: Vec<(u64, Arc<CookedTexture>)>,

    meshes: Vec<Option<MeshEntry>>,
    mesh_free: Vec<u32>,
    mesh_ids: HashMap<u64, u32>,
    mats: Vec<Option<MatEntry>>,
    mat_free: Vec<u32>,
    mat_ids: HashMap<u64, u32>,
    /// Shared chunks whose meshes and materials are still being taken in.
    incoming: VecDeque<Incoming>,
    /// Shared chunks that did not fit a scene array: tried again when space is given back.
    parked: Vec<Incoming>,
    /// Space was given back since the parked chunks were last tried.
    space_freed: bool,
    /// Test switch `WTS_VERTEX_CAP`: the vertex array counts as full at this many elements.
    vert_cap: u64,
    /// Removed shared chunks whose references are still being given back.
    outgoing: VecDeque<Outgoing>,
    garbage: Vec<Garbage>,
    /// Camera position of the last frame.
    cam_pos: DVec3,
    arena_grows: u32,
    stream_errors: u32,
    upload_ms: f64,
    /// CPU time of the frame up to its submit (`render_submit` to `render_finish`).
    submit_cpu: std::time::Duration,

    chunks: Vec<Option<Chunk>>,
    chunk_free: Vec<u32>,
    generation: u32,
    legacy: Option<Chunk>,

    queue: VecDeque<Job>,
    next_seq: u64,
    done_seq: u64,
    queued_bytes: u64,
    /// Byte ranges of the draw array to zero before the next uploads.
    fills: Vec<(u64, u64)>,
    /// (old, new, bytes): array contents to carry over after a grow.
    grow_copies: Vec<(vk::Buffer, vk::Buffer, u64)>,
    /// Buffers to free once the next submit has finished.
    deferred: Vec<Buf>,
    /// The culling steps and their buffers (compact.rs).
    compact: compact::Compact,

    frame_no: u64,
    casc: [Casc; CASCADES as usize + 1],
    /// The alternate (close) split table is in use (render-frame spec 3.1).
    close_splits: bool,
    casc_valid: u32,
    stats: FrameStats,
    stat_frames: u64,
    stat_camera_tris: u64,
    stat_shadow_tris: u64,
    stat_camera_draws: u64,
    /// The moving object (`dynamic.rs`).
    dynamic: dynamic::Dynamic,
    movers: movers::Movers,
    mirrors: mirrors::Mirrors,
    cube: cube::Cube,
    /// Screen-space occlusion (ssao.rs; env `WTS_SSAO=0` turns it off).
    ssao: ssao::Ssao,
    contact_shadows: contact_shadows::ContactShadows,
    sky: sky::SkyState,
    /// The cloud shadow layers of the frame (`cloud_shadow.rs`).
    cloud_shadow: cloud_shadow::State,

    /// Measuring runs only (all off by default): per-pass GPU marks, the culling
    /// filter, the kept depth buffer and the hidden-draw test.
    pass_timer: Option<timing::PassTimer>,
    band: Option<MeasureBand>,
    keep_depth: bool,
    occl: Option<Box<occlusion::Occl>>,
}

fn shader(d: &ash::Device, code: &[u8]) -> Result<vk::ShaderModule> {
    let _load = wts_trace::load::scope("shader module").values(code.len() as u64, 0, 0);
    let words: Vec<u32> = code
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    Ok(unsafe {
        d.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&words), None)?
    })
}

fn vk_format(f: Format, srgb: bool) -> vk::Format {
    use vk::Format as F;
    match (f, srgb) {
        (Format::Bc1, true) => F::BC1_RGBA_SRGB_BLOCK,
        (Format::Bc1, false) => F::BC1_RGBA_UNORM_BLOCK,
        (Format::Bc2, true) => F::BC2_SRGB_BLOCK,
        (Format::Bc2, false) => F::BC2_UNORM_BLOCK,
        (Format::Bc3, true) => F::BC3_SRGB_BLOCK,
        (Format::Bc3, false) => F::BC3_UNORM_BLOCK,
        (Format::Bc4, _) => F::BC4_UNORM_BLOCK,
        (Format::Bc5, _) => F::BC5_UNORM_BLOCK,
        (Format::Bc7, true) => F::BC7_SRGB_BLOCK,
        (Format::Bc7, false) => F::BC7_UNORM_BLOCK,
        (Format::Rgba8, true) => F::R8G8B8A8_SRGB,
        (Format::Rgba8, false) => F::R8G8B8A8_UNORM,
        (Format::Bgra8, true) => F::B8G8R8A8_SRGB,
        (Format::Bgra8, false) => F::B8G8R8A8_UNORM,
        (Format::Rg16, _) => F::R16G16_UNORM,
        (Format::Rgb9e5, _) => F::E5B9G9R9_UFLOAT_PACK32,
    }
}

fn barrier(
    d: &ash::Device,
    cb: vk::CommandBuffer,
    src: (vk::PipelineStageFlags2, vk::AccessFlags2),
    dst: (vk::PipelineStageFlags2, vk::AccessFlags2),
) {
    let m = [vk::MemoryBarrier2::default()
        .src_stage_mask(src.0)
        .src_access_mask(src.1)
        .dst_stage_mask(dst.0)
        .dst_access_mask(dst.1)];
    unsafe { d.cmd_pipeline_barrier2(cb, &vk::DependencyInfo::default().memory_barriers(&m)) };
}

#[allow(clippy::too_many_arguments)]
fn image_barrier(
    d: &ash::Device,
    cb: vk::CommandBuffer,
    image: vk::Image,
    aspect: vk::ImageAspectFlags,
    old: vk::ImageLayout,
    new: vk::ImageLayout,
    src: (vk::PipelineStageFlags2, vk::AccessFlags2),
    dst: (vk::PipelineStageFlags2, vk::AccessFlags2),
) {
    let b = [vk::ImageMemoryBarrier2::default()
        .image(image)
        .old_layout(old)
        .new_layout(new)
        .src_stage_mask(src.0)
        .src_access_mask(src.1)
        .dst_stage_mask(dst.0)
        .dst_access_mask(dst.1)
        .subresource_range(
            vk::ImageSubresourceRange::default()
                .aspect_mask(aspect)
                .level_count(vk::REMAINING_MIP_LEVELS)
                .layer_count(1),
        )];
    unsafe {
        d.cmd_pipeline_barrier2(cb, &vk::DependencyInfo::default().image_memory_barriers(&b))
    };
}

/// Texel block side and bytes per block.
fn block(f: Format) -> (u32, u64) {
    match f {
        Format::Bc1 | Format::Bc4 => (4, 8),
        Format::Bc2 | Format::Bc3 | Format::Bc5 | Format::Bc7 => (4, 16),
        Format::Rgba8 | Format::Bgra8 | Format::Rg16 | Format::Rgb9e5 => (1, 4),
    }
}

fn arena_bytes(f: &Flat, arena: usize) -> &[u8] {
    match arena {
        A_VERT => &f.vertices,
        A_INDEX => bytemuck::cast_slice(&f.indices),
        A_MESHLET => &f.meshlets,
        A_MVERT => bytemuck::cast_slice(&f.meshlet_vertices),
        A_MTRI => bytemuck::cast_slice(&f.meshlet_triangles),
        A_DRAW => bytemuck::cast_slice(&f.draws),
        A_INST => bytemuck::cast_slice(&f.instances),
        _ => bytemuck::cast_slice(&f.materials),
    }
}

fn flat_info(f: &Flat) -> SceneInfo {
    SceneInfo {
        draws: f.draws.len(),
        instances: f.instances.len(),
        vertices: f.vertices.len() / 24,
        triangles: f.draws.iter().map(|x| x.lods[0][1] as usize / 3).sum(),
        meshlets: f.meshlets.len() / 48,
        missing_textures: f.missing_textures,
        hidden_draws: f.hidden_draws,
        vegetation_draws: f.vegetation_draws,
        ..Default::default()
    }
}

fn env_flag(name: &str, default: bool) -> bool {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
        .map_or(default, |v| v != 0)
}

impl Renderer {
    /// A renderer with the default [`RenderConfig`] (view distance from env `WTS_VIEW`).
    pub fn new(opts: Options) -> Result<Self> {
        Self::with_config(opts, RenderConfig::default())
    }

    pub fn with_config(opts: Options, config: RenderConfig) -> Result<Self> {
        wts_trace::load_zone!("renderer create");
        let mut ctx = Ctx::new(&Wants {
            mesh_shaders: opts.mesh_shaders,
        })?;
        let mesh = ctx.mesh.is_some();
        let d = ctx.device.clone();
        let load = wts_trace::load::scope("pipelines (all)");
        // One sampled image of the stage limit goes to the vehicle cube (binding 14).
        let pipes = Self::pipelines(&d, mesh, ctx.max_textures - 1, ctx.update_after_bind)?;
        let compact = compact::Compact::new(&mut ctx, pipes.set_layout)?;
        drop(load);
        let load = wts_trace::load::scope("render targets + buffers");
        let anisotropy = ctx.props.limits.max_sampler_anisotropy.min(16.0);
        let sampler = unsafe {
            d.create_sampler(
                &vk::SamplerCreateInfo::default()
                    .mag_filter(vk::Filter::LINEAR)
                    .min_filter(vk::Filter::LINEAR)
                    .mipmap_mode(vk::SamplerMipmapMode::LINEAR)
                    .address_mode_u(vk::SamplerAddressMode::REPEAT)
                    .address_mode_v(vk::SamplerAddressMode::REPEAT)
                    .anisotropy_enable(anisotropy > 1.0)
                    .max_anisotropy(anisotropy)
                    .max_lod(vk::LOD_CLAMP_NONE),
                None,
            )?
        };
        let (w, h) = (
            opts.width * opts.supersample,
            opts.height * opts.supersample,
        );
        let extent = vk::Extent3D {
            width: w,
            height: h,
            depth: 1,
        };
        let color = ctx.image(
            &vk::ImageCreateInfo::default()
                .image_type(vk::ImageType::TYPE_2D)
                .format(COLOR)
                .extent(extent)
                .mip_levels(1)
                .array_layers(1)
                .samples(vk::SampleCountFlags::TYPE_1)
                .usage(vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC),
            vk::ImageAspectFlags::COLOR,
            "color",
        )?;
        let depth = ctx.image(
            &vk::ImageCreateInfo::default()
                .image_type(vk::ImageType::TYPE_2D)
                .format(DEPTH)
                .extent(extent)
                .mip_levels(1)
                .array_layers(1)
                .samples(vk::SampleCountFlags::TYPE_1)
                // Read back only by `measure_hidden`.
                .usage(
                    vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT
                        | vk::ImageUsageFlags::TRANSFER_SRC,
                ),
            vk::ImageAspectFlags::DEPTH,
            "depth",
        )?;
        let shadow_cfg = config
            .shadow
            .clamped_for_device(ctx.props.limits.max_image_dimension2_d);
        let (atlas_w, atlas_h) = shadow_cfg.atlas_extent();
        let shadow = ctx.image(
            &vk::ImageCreateInfo::default()
                .image_type(vk::ImageType::TYPE_2D)
                .format(DEPTH)
                .extent(vk::Extent3D {
                    width: atlas_w,
                    height: atlas_h,
                    depth: 1,
                })
                .mip_levels(1)
                .array_layers(1)
                .samples(vk::SampleCountFlags::TYPE_1)
                .usage(
                    vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
                ),
            vk::ImageAspectFlags::DEPTH,
            "shadow atlas",
        )?;
        // Reverse-Z: lit when the point is at least as near the sun as the stored depth.
        let shadow_sampler = unsafe {
            d.create_sampler(
                &vk::SamplerCreateInfo::default()
                    .mag_filter(vk::Filter::LINEAR)
                    .min_filter(vk::Filter::LINEAR)
                    .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .compare_enable(true)
                    .compare_op(vk::CompareOp::GREATER_OR_EQUAL),
                None,
            )?
        };
        let shadow_raw_sampler = unsafe {
            d.create_sampler(
                &vk::SamplerCreateInfo::default()
                    .mag_filter(vk::Filter::NEAREST)
                    .min_filter(vk::Filter::NEAREST)
                    .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .compare_enable(false),
                None,
            )?
        };
        let readback = ctx.buffer(
            u64::from(w * h * 4),
            vk::BufferUsageFlags::TRANSFER_DST,
            MemoryLocation::GpuToCpu,
            "readback",
        )?;
        let meter = meter::Meter::new(
            ctx.buffer(
                u64::from(meter::GRID.0 * meter::GRID.1 * 4),
                vk::BufferUsageFlags::TRANSFER_DST,
                MemoryLocation::GpuToCpu,
                "meter",
            )?,
            w,
            h,
        );
        let frame_ubo = ctx.buffer(
            size_of::<Frame>() as u64,
            vk::BufferUsageFlags::UNIFORM_BUFFER,
            MemoryLocation::CpuToGpu,
            "frame",
        )?;
        let queries = unsafe {
            d.create_query_pool(
                &vk::QueryPoolCreateInfo::default()
                    .query_type(vk::QueryType::TIMESTAMP)
                    .query_count(STAMPS),
                None,
            )?
        };
        let cb = unsafe {
            d.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(ctx.pool)
                    .command_buffer_count(1),
            )?[0]
        };
        let fence = unsafe { d.create_fence(&vk::FenceCreateInfo::default(), None)? };

        // The scene arrays start empty and grow on first use (or to `config.reserve`).
        let storage = vk::BufferUsageFlags::STORAGE_BUFFER;
        let mut arenas = Vec::with_capacity(8);
        for a in 0..8 {
            if ctx.sparse && a <= A_MTRI {
                // The mesh arrays: a buffer over the whole range one binding can span, memory as
                // it fills. The free list starts empty and takes the sizes a whole buffer would
                // (the reserve, then doubling), so every mesh lands at the address it had before.
                let cap = Self::sparse_cap(a);
                let s = ctx.sparse_buffer(
                    u64::from(cap) * ELEM[a],
                    Self::arena_usage(a),
                    ARENA_NAME[a],
                )?;
                arenas.push(Arena {
                    buf: Buf {
                        buf: s.buf,
                        alloc: None,
                        size: u64::from(cap) * ELEM[a],
                        tag: 0,
                    },
                    ranges: Ranges::new(0),
                    sparse: Some(s),
                });
                continue;
            }
            arenas.push(Arena {
                buf: ctx.buffer(
                    16,
                    Self::arena_usage(a),
                    MemoryLocation::GpuOnly,
                    ARENA_NAME[a],
                )?,
                ranges: Ranges::new(0),
                sparse: None,
            });
        }
        let Ok(arenas) = <[Arena; 8]>::try_from(arenas) else {
            unreachable!()
        };
        let cmds = ctx.buffer(
            (BUCKETS + mirrors::EXTRA_CMDS) * 24,
            storage | vk::BufferUsageFlags::INDIRECT_BUFFER,
            MemoryLocation::GpuOnly,
            "commands",
        )?;
        let counts = ctx.buffer(
            mirrors::COUNTS_BYTES,
            storage
                | vk::BufferUsageFlags::INDIRECT_BUFFER
                | vk::BufferUsageFlags::TRANSFER_DST
                | vk::BufferUsageFlags::TRANSFER_SRC,
            MemoryLocation::GpuOnly,
            "counts",
        )?;
        let mut stats_buf = ctx.buffer(
            mirrors::COUNTS_BYTES,
            vk::BufferUsageFlags::TRANSFER_DST,
            MemoryLocation::GpuToCpu,
            "stats",
        )?;
        stats_buf.mapped()[..mirrors::COUNTS_BYTES as usize].fill(0);
        let mut chunk_buf = ctx.buffer(
            u64::from(MAX_CHUNKS) * 16,
            storage,
            MemoryLocation::CpuToGpu,
            "chunk offsets",
        )?;
        chunk_buf.mapped()[..(MAX_CHUNKS * 16) as usize].fill(0);
        let mut glass_drop_buf = ctx.buffer(
            (glass_drops::MAX_GLASS_DROPS * std::mem::size_of::<glass_drops::GlassDrop>()) as u64,
            storage,
            MemoryLocation::CpuToGpu,
            "glass drops",
        )?;
        glass_drop_buf.mapped().fill(0);
        let staging = ctx.buffer(
            STAGING,
            vk::BufferUsageFlags::TRANSFER_SRC,
            MemoryLocation::CpuToGpu,
            "staging",
        )?;

        let tex_slots = (ctx.max_textures - 1).min(TEX_SLOTS_MAX);
        let sizes = [
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::UNIFORM_BUFFER,
                descriptor_count: 1,
            },
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::STORAGE_BUFFER,
                descriptor_count: 11 + VERT_PAGES - 1,
            },
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::SAMPLER,
                descriptor_count: 1,
            },
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
                descriptor_count: 2,
            },
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::SAMPLED_IMAGE,
                descriptor_count: tex_slots + 3,
            },
        ];
        let pool_flags = if ctx.update_after_bind {
            vk::DescriptorPoolCreateFlags::UPDATE_AFTER_BIND
        } else {
            vk::DescriptorPoolCreateFlags::empty()
        };
        let pool = unsafe {
            d.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .flags(pool_flags)
                    .max_sets(1)
                    .pool_sizes(&sizes),
                None,
            )?
        };
        let counts_var = [tex_slots];
        let mut var = vk::DescriptorSetVariableDescriptorCountAllocateInfo::default()
            .descriptor_counts(&counts_var);
        let set = unsafe {
            d.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(pool)
                    .set_layouts(&[pipes.set_layout])
                    .push_next(&mut var),
            )?[0]
        };

        let view = config.view.params().with_env_overrides();
        let mut r = Renderer {
            ctx,
            opts,
            config,
            view,
            pipes,
            sampler,
            shadow_sampler,
            shadow_raw_sampler,
            shadow_cfg,
            color,
            depth,
            shadow,
            shadow_ready: false,
            sun: sun_dir(DAY_SUN.0, DAY_SUN.1),
            daylight: None,
            weather: weather::WeatherState::default(),
            rain_streaks: rain_streaks::RainStreaks::default(),
            spots: Default::default(),
            map_lights: Box::new([daylight::MapLight::default(); gpu_types::MAX_LAMPS]),
            map_flags: Box::new([0; gpu_types::MAX_LAMPS]),
            map_light_n: 0,
            vehicle_lights: [daylight::MapLight::default(); gpu_types::MAX_VEHICLE_LIGHTS],
            vehicle_light_n: 0,
            flares: Vec::with_capacity(gpu_types::MAX_FLARES),
            glass_drop_n: 0,
            glass_drop_buf,
            lamps: [0.0; 4],
            signals: [
                0.0,
                0.0,
                0.0,
                f32::from(u8::from(
                    std::env::var("OTS_ENGINE").is_ok_and(|v| v == "off"),
                )),
            ], // w: OTS_ENGINE=off starts the screens dark (stills)
            dash: [[1.0, 1.0, 1.0, 0.0]; 8],
            readback,
            meter,
            exposure_used: EXPOSURE,
            adapt_stops: None,
            adapt_last: Instant::now(),
            fixed_grade: None,
            frame_ubo,
            queries,
            cb,
            fence,
            mesh,
            prepass: env_flag("WTS_PREPASS", DEFAULT_PREPASS),
            stagger: env_flag("WTS_SHADOW_STAGGER", true),
            arenas,
            cmds,
            counts,
            stats_buf,
            chunk_buf,
            staging,
            flush_staging: None,
            pool,
            set,
            tex: Vec::new(),
            tex_free: Vec::new(),
            tex_ids: HashMap::with_capacity(1 << 14),
            tex_slots,
            tex_bytes: 0,
            dropped_textures: 0,
            tex_swaps: Vec::with_capacity(256),
            tex_bias: 0,
            tex_restreams: 0,
            tex_source: None,
            tex_ready: Vec::with_capacity(shared::TEX_READY_CAP),
            meshes: Vec::with_capacity(1 << 16),
            mesh_free: Vec::with_capacity(1 << 16),
            mesh_ids: HashMap::with_capacity(1 << 16),
            mats: Vec::with_capacity(1 << 15),
            mat_free: Vec::with_capacity(1 << 15),
            mat_ids: HashMap::with_capacity(1 << 15),
            incoming: VecDeque::with_capacity(64),
            parked: Vec::with_capacity(16),
            space_freed: false,
            vert_cap: std::env::var("WTS_VERTEX_CAP")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(u64::MAX),
            outgoing: VecDeque::with_capacity(64),
            garbage: Vec::with_capacity(1 << 14),
            cam_pos: DVec3::ZERO,
            arena_grows: 0,
            stream_errors: 0,
            upload_ms: 0.0,
            submit_cpu: std::time::Duration::ZERO,
            chunks: Vec::with_capacity(MAX_CHUNKS as usize),
            chunk_free: Vec::with_capacity(MAX_CHUNKS as usize),
            generation: 0,
            legacy: None,
            queue: VecDeque::with_capacity(1 << 17),
            next_seq: 1,
            done_seq: 0,
            queued_bytes: 0,
            fills: Vec::new(),
            grow_copies: Vec::new(),
            deferred: Vec::new(),
            compact,
            frame_no: 0,
            casc: [Casc::default(); CASCADES as usize + 1],
            close_splits: false,
            casc_valid: 0,
            stats: FrameStats::default(),
            stat_frames: 0,
            stat_camera_tris: 0,
            stat_shadow_tris: 0,
            stat_camera_draws: 0,
            dynamic: dynamic::Dynamic::default(),
            movers: movers::Movers::default(),
            mirrors: mirrors::Mirrors::default(),
            cube: cube::Cube::default(),
            ssao: ssao::Ssao::default(),
            contact_shadows: contact_shadows::ContactShadows::default(),
            sky: sky::SkyState::default(),
            cloud_shadow: cloud_shadow::State::default(),
            pass_timer: None,
            band: None,
            keep_depth: false,
            occl: None,
        };
        drop(load);
        r.write_buffer_descriptors();
        r.ssao = ssao::Ssao::new(&mut r.ctx, w, h)?;
        if let Some(view) = r.ssao.result_view() {
            let info = [vk::DescriptorImageInfo::default()
                .image_view(view)
                .image_layout(vk::ImageLayout::GENERAL)];
            unsafe {
                r.ctx.device.update_descriptor_sets(
                    &[vk::WriteDescriptorSet::default()
                        .dst_set(r.set)
                        .dst_binding(15)
                        .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                        .image_info(&info)],
                    &[],
                )
            };
        }
        if r.shadow_cfg.contact_shadows {
            if let Some((_, gview)) = r.ssao.gbuf() {
                r.contact_shadows = contact_shadows::ContactShadows::new(&mut r.ctx, w, h, gview)?;
                if let Some(view) = r.contact_shadows.result_view() {
                    let info = [vk::DescriptorImageInfo::default()
                        .image_view(view)
                        .image_layout(vk::ImageLayout::GENERAL)];
                    unsafe {
                        r.ctx.device.update_descriptor_sets(
                            &[vk::WriteDescriptorSet::default()
                                .dst_set(r.set)
                                .dst_binding(17)
                                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                                .image_info(&info)],
                            &[],
                        )
                    };
                }
            }
        }
        let _load = wts_trace::load::scope("reserve scene arrays");
        if let Some(reserve) = r.config.reserve {
            r.reserve_arenas(&reserve)?;
        }
        Ok(r)
    }

    /// Turns the per-pass GPU marks and frame counters on or off (off by default).
    /// Changes no pixel. See [`timing`].
    pub fn set_pass_timing(&mut self, on: bool) -> Result<()> {
        if on && self.pass_timer.is_none() {
            self.pass_timer = Some(timing::PassTimer::new(
                &self.ctx.device,
                self.ctx.props.limits.timestamp_period,
            )?);
        } else if !on {
            if let Some(t) = self.pass_timer.take() {
                t.destroy(&self.ctx.device);
            }
        }
        Ok(())
    }

    /// Pass times and counters of the last frame; `None` while pass timing is off.
    pub fn pass_times(&self) -> Option<PassTimes> {
        self.pass_timer.as_ref().map(|t| t.last)
    }

    /// Measuring filter: draw only one distance band and material class (`None`: everything).
    /// This changes the picture; it is for cost splits, never for normal frames.
    pub fn set_measure_band(&mut self, band: Option<MeasureBand>) {
        self.band = band;
    }

    pub fn device_name(&self) -> &str {
        &self.ctx.name
    }

    pub fn mesh_shaders(&self) -> bool {
        self.mesh
    }

    /// Totals over the whole scene and every chunk.
    pub fn scene_info(&self) -> SceneInfo {
        let mut t = SceneInfo::default();
        for c in self.legacy.iter().chain(self.chunks.iter().flatten()) {
            t.draws += c.info.draws;
            t.instances += c.info.instances;
            t.vertices += c.info.vertices;
            t.triangles += c.info.triangles;
            t.meshlets += c.info.meshlets;
            t.missing_textures += c.info.missing_textures;
            t.hidden_draws += c.info.hidden_draws;
            t.vegetation_draws += c.info.vegetation_draws;
        }
        t.textures = self.tex_ids.len();
        t.texture_bytes = self.tex_bytes;
        t.geometry_bytes = [A_VERT, A_INDEX, A_MESHLET, A_MVERT, A_MTRI]
            .iter()
            .map(|&a| u64::from(self.arenas[a].ranges.used()) * ELEM[a])
            .sum();
        t.dropped_textures = self.dropped_textures;
        t
    }

    pub fn view_distance(&self) -> ViewDistance {
        self.config.view
    }

    /// Sets the view-distance step (object, shadow and vegetation distances together).
    pub fn set_view_distance(&mut self, view: ViewDistance) {
        self.config.view = view;
        self.set_view_params(view.params());
    }

    pub fn view_params(&self) -> ViewParams {
        self.view
    }

    /// Sets single view values (a step changed by hand).
    pub fn set_view_params(&mut self, params: ViewParams) {
        self.view = params;
        self.casc_valid = 0;
    }

    /// Switches the sun-shadow mode (`stock`, `stable`, `soft`, `ultra`) at runtime,
    /// lazily initializing screen-space contact shadows if `ultra` is selected.
    pub fn set_shadow_mode(&mut self, mode: ShadowMode) -> Result<()> {
        if self.shadow_cfg.mode == mode {
            return Ok(());
        }
        self.shadow_cfg.mode = mode;
        self.shadow_cfg.contact_shadows = mode == ShadowMode::Ultra;
        if self.shadow_cfg.contact_shadows && !self.contact_shadows.active() {
            if let Some((_, gview)) = self.ssao.gbuf() {
                let w = self.opts.width * self.opts.supersample;
                let h = self.opts.height * self.opts.supersample;
                self.contact_shadows = contact_shadows::ContactShadows::new(&mut self.ctx, w, h, gview)?;
                if let Some(view) = self.contact_shadows.result_view() {
                    let info = [vk::DescriptorImageInfo::default()
                        .image_view(view)
                        .image_layout(vk::ImageLayout::GENERAL)];
                    unsafe {
                        self.ctx.device.update_descriptor_sets(
                            &[vk::WriteDescriptorSet::default()
                                .dst_set(self.set)
                                .dst_binding(17)
                                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                                .image_info(&info)],
                            &[],
                        );
                    }
                }
            }
        }
        Ok(())
    }

    /// What the GPU culling emitted in the last frame.
    pub fn frame_stats(&self) -> FrameStats {
        self.stats
    }

    /// Chunk bytes still waiting for their upload slice.
    pub fn pending_upload_bytes(&self) -> u64 {
        self.queued_bytes
    }

    pub fn chunk_count(&self) -> usize {
        self.chunks.iter().flatten().count()
    }

    /// True once the chunk's last upload slice has been drawn with.
    pub fn chunk_ready(&self, id: ChunkId) -> bool {
        self.chunks
            .get(id.slot as usize)
            .and_then(|c| c.as_ref())
            .is_some_and(|c| c.generation == id.generation && c.visible)
    }

    /// GPU memory in use. Walks the allocator, so call it outside the frame loop.
    pub fn gpu_memory(&self) -> GpuMemory {
        let report = self.ctx.alloc.as_ref().unwrap().generate_report();
        GpuMemory {
            allocated: report.total_allocated_bytes + self.ctx.sparse_bytes,
            reserved: report.total_capacity_bytes + self.ctx.sparse_bytes,
            arena_capacity: (0..8).map(|a| self.arena_held(a)).sum(),
            arena_used: (0..8)
                .map(|a| u64::from(self.arenas[a].ranges.used()) * ELEM[a])
                .sum(),
            texture_bytes: self.tex_bytes,
            textures: self.tex_ids.len() as u32,
            chunks: self.chunk_count() as u32,
        }
    }

    fn arena_usage(a: usize) -> vk::BufferUsageFlags {
        let u = vk::BufferUsageFlags::STORAGE_BUFFER
            | vk::BufferUsageFlags::TRANSFER_DST
            | vk::BufferUsageFlags::TRANSFER_SRC;
        if a == A_INDEX {
            u | vk::BufferUsageFlags::INDEX_BUFFER
        } else {
            u
        }
    }

    /// Points every buffer binding at the current buffers. Only between frames.
    fn write_buffer_descriptors(&self) {
        let info = |b: vk::Buffer| {
            [vk::DescriptorBufferInfo::default()
                .buffer(b)
                .range(vk::WHOLE_SIZE)]
        };
        let ubo = info(self.frame_ubo.buf);
        // The vertex array is bound as `VERT_PAGES` pages of one buffer, each within the range
        // one storage buffer binding can span. A page past the end of a small (not sparse)
        // buffer is bound over its start; no vertex index reaches it.
        let vsize = self.arenas[A_VERT].buf.size;
        let vpage = u64::from(VERT_PAGE) * ELEM[A_VERT];
        let verts: [vk::DescriptorBufferInfo; VERT_PAGES as usize] = std::array::from_fn(|p| {
            let at = p as u64 * vpage;
            let at = if at < vsize { at } else { 0 };
            vk::DescriptorBufferInfo::default()
                .buffer(self.arenas[A_VERT].buf.buf)
                .offset(at)
                .range((vsize - at).min(vpage))
        });
        let mut ssbos: [(u32, [vk::DescriptorBufferInfo; 1]); 10] =
            [(0, info(vk::Buffer::null())); 10];
        let mut n = 0;
        for a in 0..8 {
            if let Some(binding) = ARENA_BINDING[a].filter(|_| a != A_VERT) {
                ssbos[n] = (binding, info(self.arenas[a].buf.buf));
                n += 1;
            }
        }
        ssbos[6] = (8, info(self.cmds.buf));
        ssbos[7] = (9, info(self.counts.buf));
        ssbos[8] = (12, info(self.chunk_buf.buf));
        ssbos[9] = (13, info(self.glass_drop_buf.buf));
        let samp = [vk::DescriptorImageInfo::default().sampler(self.sampler)];
        let shadow_info = [vk::DescriptorImageInfo::default()
            .sampler(self.shadow_sampler)
            .image_view(self.shadow.view)
            .image_layout(vk::ImageLayout::DEPTH_READ_ONLY_OPTIMAL)];
        let shadow_raw_info = [vk::DescriptorImageInfo::default()
            .sampler(self.shadow_raw_sampler)
            .image_view(self.shadow.view)
            .image_layout(vk::ImageLayout::DEPTH_READ_ONLY_OPTIMAL)];
        let mut writes = [vk::WriteDescriptorSet::default(); 15];
        writes[0] = vk::WriteDescriptorSet::default()
            .dst_set(self.set)
            .dst_binding(0)
            .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
            .buffer_info(&ubo);
        for (i, (binding, info)) in ssbos.iter().enumerate() {
            writes[1 + i] = vk::WriteDescriptorSet::default()
                .dst_set(self.set)
                .dst_binding(*binding)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(info);
        }
        writes[11] = vk::WriteDescriptorSet::default()
            .dst_set(self.set)
            .dst_binding(4)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .buffer_info(&verts);
        writes[12] = vk::WriteDescriptorSet::default()
            .dst_set(self.set)
            .dst_binding(10)
            .descriptor_type(vk::DescriptorType::SAMPLER)
            .image_info(&samp);
        writes[13] = vk::WriteDescriptorSet::default()
            .dst_set(self.set)
            .dst_binding(11)
            .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
            .image_info(&shadow_info);
        writes[14] = vk::WriteDescriptorSet::default()
            .dst_set(self.set)
            .dst_binding(16)
            .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
            .image_info(&shadow_raw_info);
        unsafe { self.ctx.device.update_descriptor_sets(&writes, &[]) };
    }

    fn pipelines(d: &ash::Device, mesh: bool, max_textures: u32, uab: bool) -> Result<Pipes> {
        let n = |b: u32, t: vk::DescriptorType, stages: vk::ShaderStageFlags| {
            vk::DescriptorSetLayoutBinding::default()
                .binding(b)
                .descriptor_type(t)
                .descriptor_count(1)
                .stage_flags(stages)
        };
        let all = vk::ShaderStageFlags::ALL;
        let ssbo = vk::DescriptorType::STORAGE_BUFFER;
        let mut bindings = vec![n(0, vk::DescriptorType::UNIFORM_BUFFER, all)];
        bindings.extend(
            (1..=9).map(|b| n(b, ssbo, all).descriptor_count(if b == 4 { VERT_PAGES } else { 1 })),
        );
        bindings.push(n(
            10,
            vk::DescriptorType::SAMPLER,
            vk::ShaderStageFlags::FRAGMENT,
        ));
        bindings.push(n(
            11,
            vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
            vk::ShaderStageFlags::FRAGMENT,
        ));
        bindings.push(n(12, ssbo, all));
        bindings.push(n(13, ssbo, all));
        // The vehicle cube (cube.rs), written when the cube is first made.
        bindings.push(n(
            14,
            vk::DescriptorType::SAMPLED_IMAGE,
            vk::ShaderStageFlags::FRAGMENT,
        ));
        // The SSAO result (ssao.rs), written when the effect is first made.
        bindings.push(n(
            15,
            vk::DescriptorType::SAMPLED_IMAGE,
            vk::ShaderStageFlags::FRAGMENT,
        ));
        // Raw shadow depth for PCSS blocker search (shadows.rs).
        bindings.push(n(
            16,
            vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
            vk::ShaderStageFlags::FRAGMENT,
        ));
        // Screen-space contact shadows (contact_shadows.rs).
        bindings.push(n(
            17,
            vk::DescriptorType::SAMPLED_IMAGE,
            vk::ShaderStageFlags::FRAGMENT,
        ));
        bindings.push(
            n(
                18,
                vk::DescriptorType::SAMPLED_IMAGE,
                vk::ShaderStageFlags::FRAGMENT,
            )
            .descriptor_count(max_textures),
        );
        let mut flags = vec![vk::DescriptorBindingFlags::empty(); 14];
        let uab_flag = if uab {
            vk::DescriptorBindingFlags::UPDATE_AFTER_BIND
        } else {
            vk::DescriptorBindingFlags::empty()
        };
        flags.push(vk::DescriptorBindingFlags::PARTIALLY_BOUND | uab_flag);
        flags.push(vk::DescriptorBindingFlags::PARTIALLY_BOUND | uab_flag);
        flags.push(vk::DescriptorBindingFlags::empty()); // binding 16: shadow_depth
        flags.push(vk::DescriptorBindingFlags::PARTIALLY_BOUND | uab_flag); // binding 17: sss_tex
        flags.push(
            vk::DescriptorBindingFlags::PARTIALLY_BOUND
                | vk::DescriptorBindingFlags::VARIABLE_DESCRIPTOR_COUNT
                | uab_flag,
        );
        let layout_flags = if uab {
            vk::DescriptorSetLayoutCreateFlags::UPDATE_AFTER_BIND_POOL
        } else {
            vk::DescriptorSetLayoutCreateFlags::empty()
        };
        let mut flag_info =
            vk::DescriptorSetLayoutBindingFlagsCreateInfo::default().binding_flags(&flags);
        let set_layout = unsafe {
            d.create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default()
                    .flags(layout_flags)
                    .bindings(&bindings)
                    .push_next(&mut flag_info),
                None,
            )?
        };
        let push = [vk::PushConstantRange::default().stage_flags(all).size(4)];
        let layout = unsafe {
            d.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default()
                    .set_layouts(&[set_layout])
                    .push_constant_ranges(&push),
                None,
            )?
        };

        let vert = shader(d, spv!("draw.vert"))?;
        let task = shader(d, spv!("draw.task"))?;
        let meshm = shader(d, spv!("draw.mesh"))?;
        let frag = shader(d, spv!("draw.frag"))?;
        // Opaque variant: the same shader with early depth tests declared. Measuring: WTS_AB 16 puts
        // the shader as it was before the opaque pass lost its discards on every pass.
        let frag_early = shader(d, spv!("draw_early.frag"))?;
        let frag_old = shader(d, spv!("draw_old.frag"))?;
        let sky_v = shader(d, spv!("sky.vert"))?;
        let sky_f = shader(d, spv!("sky.frag"))?;

        // Set for the flare pipeline alone: the blend adds, and nothing is pulled in depth.
        let additive = std::cell::Cell::new(false);
        let no_bias = std::cell::Cell::new(false);
        // Set for the vehicle cube's pipelines: an HDR float target (cube.rs).
        let hdr = std::cell::Cell::new(false);
        let graphics = |stages: &[vk::PipelineShaderStageCreateInfo<'_>],
                        depth_write: bool,
                        depth_test: bool,
                        blend: bool,
                        shadow: bool,
                        compare: vk::CompareOp,
                        color_write: bool|
         -> Result<vk::Pipeline> {
            let additive = additive.get();
            let pull_bias = blend && !additive && !no_bias.get();
            let formats = [if hdr.get() { cube::CUBE_FORMAT } else { COLOR }];
            let mut rendering =
                vk::PipelineRenderingCreateInfo::default().depth_attachment_format(DEPTH);
            if !shadow {
                rendering = rendering.color_attachment_formats(&formats);
            }
            // Reverse-Z: a positive bias means closer. Decals come toward the camera;
            // shadow casters go away from the sun.
            let (bias, slope) = if pull_bias {
                (DECAL_BIAS, DECAL_SLOPE)
            } else if shadow {
                (-1.0, -1.5)
            } else {
                (0.0, 0.0)
            };
            let input = vk::PipelineInputAssemblyStateCreateInfo::default()
                .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
            let viewport = vk::PipelineViewportStateCreateInfo::default()
                .viewport_count(1)
                .scissor_count(1);
            // Blend pass = decals (lane paint, .over): pull them toward the camera.
            // Reverse-Z, so a positive bias means closer.
            let raster = vk::PipelineRasterizationStateCreateInfo::default()
                .polygon_mode(vk::PolygonMode::FILL)
                .cull_mode(vk::CullModeFlags::NONE)
                .line_width(1.0)
                .depth_bias_enable(pull_bias || shadow)
                .depth_bias_constant_factor(bias)
                .depth_bias_slope_factor(slope);
            let ms = vk::PipelineMultisampleStateCreateInfo::default()
                .rasterization_samples(vk::SampleCountFlags::TYPE_1);
            let ds = vk::PipelineDepthStencilStateCreateInfo::default()
                .depth_test_enable(depth_test)
                .depth_write_enable(depth_write)
                .depth_compare_op(compare);
            let att = [vk::PipelineColorBlendAttachmentState::default()
                .blend_enable(blend)
                .src_color_blend_factor(if additive {
                    vk::BlendFactor::ONE
                } else {
                    vk::BlendFactor::SRC_ALPHA
                })
                .dst_color_blend_factor(if additive {
                    vk::BlendFactor::ONE
                } else {
                    vk::BlendFactor::ONE_MINUS_SRC_ALPHA
                })
                .color_blend_op(vk::BlendOp::ADD)
                .src_alpha_blend_factor(vk::BlendFactor::ZERO)
                .dst_alpha_blend_factor(vk::BlendFactor::ONE)
                .alpha_blend_op(vk::BlendOp::ADD)
                .color_write_mask(if color_write {
                    vk::ColorComponentFlags::RGBA
                } else {
                    vk::ColorComponentFlags::empty()
                })];
            let cb = if shadow {
                vk::PipelineColorBlendStateCreateInfo::default()
            } else {
                vk::PipelineColorBlendStateCreateInfo::default().attachments(&att)
            };
            let dynamic = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
            let dyn_state = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic);
            let vin = vk::PipelineVertexInputStateCreateInfo::default();
            let info = vk::GraphicsPipelineCreateInfo::default()
                .stages(stages)
                .vertex_input_state(&vin)
                .input_assembly_state(&input)
                .viewport_state(&viewport)
                .rasterization_state(&raster)
                .multisample_state(&ms)
                .depth_stencil_state(&ds)
                .color_blend_state(&cb)
                .dynamic_state(&dyn_state)
                .layout(layout)
                .push_next(&mut rendering);
            let _load = wts_trace::load::scope("pipeline").values(stages.len() as u64, u64::from(shadow), u64::from(blend)).text(|| format!("graphics: {} stages, depth_write {depth_write}, blend {blend}, shadow {shadow}, color_write {color_write}", stages.len()));
            Ok(unsafe {
                d.create_graphics_pipelines(vk::PipelineCache::null(), &[info], None)
                    .map_err(|(_, e)| e)?[0]
            })
        };
        let sky = graphics(
            &[
                vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::VERTEX)
                    .module(sky_v)
                    .name(c"main"),
                vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::FRAGMENT)
                    .module(sky_f)
                    .name(c"main"),
            ],
            false,
            true,
            false,
            false,
            vk::CompareOp::GREATER_OR_EQUAL,
            true,
        )?;
        let (flare_v, flare_f) = (
            shader(d, spv!("flare.vert"))?,
            shader(d, spv!("flare.frag"))?,
        );
        additive.set(true);
        let flare = graphics(
            &[
                vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::VERTEX)
                    .module(flare_v)
                    .name(c"main"),
                vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::FRAGMENT)
                    .module(flare_f)
                    .name(c"main"),
            ],
            false,
            true,
            true,
            false,
            vk::CompareOp::GREATER_OR_EQUAL,
            true,
        )?;
        additive.set(false);
        let (rain_v, rain_f) = (shader(d, spv!("rain.vert"))?, shader(d, spv!("rain.frag"))?);
        let rain = graphics(
            &[
                vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::VERTEX)
                    .module(rain_v)
                    .name(c"main"),
                vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::FRAGMENT)
                    .module(rain_f)
                    .name(c"main"),
            ],
            false,
            true,
            true,
            false,
            vk::CompareOp::GREATER_OR_EQUAL,
            true,
        )?;
        let (gd_v, gd_f) = (
            shader(d, spv!("glass_drops.vert"))?,
            shader(d, spv!("glass_drops.frag"))?,
        );
        no_bias.set(true);
        let glass_drops = graphics(
            &[
                vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::VERTEX)
                    .module(gd_v)
                    .name(c"main"),
                vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::FRAGMENT)
                    .module(gd_f)
                    .name(c"main"),
            ],
            false,
            true,
            true,
            false,
            vk::CompareOp::GREATER_OR_EQUAL,
            true,
        )?;
        no_bias.set(false);
        let shadow_f = shader(d, spv!("shadow.frag"))?;
        let shadow = {
            let fs = vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(shadow_f)
                .name(c"main");
            let stages: Vec<vk::PipelineShaderStageCreateInfo<'_>> = if mesh {
                vec![
                    vk::PipelineShaderStageCreateInfo::default()
                        .stage(vk::ShaderStageFlags::TASK_EXT)
                        .module(task)
                        .name(c"main"),
                    vk::PipelineShaderStageCreateInfo::default()
                        .stage(vk::ShaderStageFlags::MESH_EXT)
                        .module(meshm)
                        .name(c"main"),
                    fs,
                ]
            } else {
                vec![
                    vk::PipelineShaderStageCreateInfo::default()
                        .stage(vk::ShaderStageFlags::VERTEX)
                        .module(vert)
                        .name(c"main"),
                    fs,
                ]
            };
            graphics(
                &stages,
                true,
                true,
                false,
                true,
                vk::CompareOp::GREATER_OR_EQUAL,
                true,
            )?
        };
        // The four colour passes, then the cut-out depth pre-pass: the colour shader cut short
        // after its discard rule (PASS 4), colour writes off, so both passes keep the same pixels.
        // Then the vehicle cube's opaque, cut-out and blended passes (HDR target, `HDR_OUT` 1).
        let mut passes = [vk::Pipeline::null(); 8];
        for (slot, p) in passes.iter_mut().enumerate() {
            let cube_pass = slot >= 5;
            let pass = if cube_pass { slot - 5 } else { slot };
            hdr.set(cube_pass);
            let mut value = [0u8; 8];
            value[..4].copy_from_slice(&(pass as u32).to_le_bytes());
            value[4..].copy_from_slice(&u32::from(cube_pass).to_le_bytes());
            let entries = [
                vk::SpecializationMapEntry::default()
                    .constant_id(0)
                    .offset(0)
                    .size(4),
                vk::SpecializationMapEntry::default()
                    .constant_id(1)
                    .offset(4)
                    .size(4),
            ];
            let spec = vk::SpecializationInfo::default()
                .map_entries(&entries)
                .data(&value);
            let fs = vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(if ab() & 16 != 0 {
                    frag_old
                } else if pass == 0 {
                    frag_early
                } else {
                    frag
                })
                .name(c"main")
                .specialization_info(&spec);
            let stages: Vec<vk::PipelineShaderStageCreateInfo<'_>> = if mesh {
                vec![
                    vk::PipelineShaderStageCreateInfo::default()
                        .stage(vk::ShaderStageFlags::TASK_EXT)
                        .module(task)
                        .name(c"main"),
                    vk::PipelineShaderStageCreateInfo::default()
                        .stage(vk::ShaderStageFlags::MESH_EXT)
                        .module(meshm)
                        .name(c"main"),
                    fs,
                ]
            } else {
                vec![
                    vk::PipelineShaderStageCreateInfo::default()
                        .stage(vk::ShaderStageFlags::VERTEX)
                        .module(vert)
                        .name(c"main"),
                    fs,
                ]
            };
            let compare = if pass == 3 {
                vk::CompareOp::EQUAL
            } else {
                vk::CompareOp::GREATER_OR_EQUAL
            };
            *p = graphics(
                &stages,
                pass < 2 || pass == 4,
                true,
                pass == 2,
                false,
                compare,
                pass != 4,
            )?;
        }
        let one = 1u32.to_le_bytes();
        let sky_entries = [vk::SpecializationMapEntry::default()
            .constant_id(1)
            .offset(0)
            .size(4)];
        let sky_spec = vk::SpecializationInfo::default()
            .map_entries(&sky_entries)
            .data(&one);
        hdr.set(true);
        let cube_sky = graphics(
            &[
                vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::VERTEX)
                    .module(sky_v)
                    .name(c"main"),
                vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::FRAGMENT)
                    .module(sky_f)
                    .name(c"main")
                    .specialization_info(&sky_spec),
            ],
            false,
            true,
            false,
            false,
            vk::CompareOp::GREATER_OR_EQUAL,
            true,
        )?;
        hdr.set(false);
        // The SSAO pre-pass: the same shader, `PASS` 5, into the float normal target, depth written.
        hdr.set(true);
        let ao_pre = {
            let mut value = [0u8; 8];
            value[..4].copy_from_slice(&5u32.to_le_bytes());
            let entries = [
                vk::SpecializationMapEntry::default()
                    .constant_id(0)
                    .offset(0)
                    .size(4),
                vk::SpecializationMapEntry::default()
                    .constant_id(1)
                    .offset(4)
                    .size(4),
            ];
            let spec = vk::SpecializationInfo::default()
                .map_entries(&entries)
                .data(&value);
            let fs = vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(frag)
                .name(c"main")
                .specialization_info(&spec);
            let stages: Vec<vk::PipelineShaderStageCreateInfo<'_>> = if mesh {
                vec![
                    vk::PipelineShaderStageCreateInfo::default()
                        .stage(vk::ShaderStageFlags::TASK_EXT)
                        .module(task)
                        .name(c"main"),
                    vk::PipelineShaderStageCreateInfo::default()
                        .stage(vk::ShaderStageFlags::MESH_EXT)
                        .module(meshm)
                        .name(c"main"),
                    fs,
                ]
            } else {
                vec![
                    vk::PipelineShaderStageCreateInfo::default()
                        .stage(vk::ShaderStageFlags::VERTEX)
                        .module(vert)
                        .name(c"main"),
                    fs,
                ]
            };
            graphics(
                &stages,
                true,
                true,
                false,
                false,
                vk::CompareOp::GREATER_OR_EQUAL,
                true,
            )?
        };
        hdr.set(false);
        let (draw, prepass, cube_draw) = (
            [passes[0], passes[1], passes[2], passes[3]],
            passes[4],
            [passes[5], passes[6], passes[7]],
        );
        unsafe {
            for m in [
                vert, task, meshm, frag, frag_early, frag_old, shadow_f, sky_v, sky_f, flare_v,
                flare_f, rain_v, rain_f, gd_v, gd_f,
            ] {
                d.destroy_shader_module(m, None);
            }
        }
        Ok(Pipes {
            layout,
            set_layout,
            sky,
            flare,
            rain,
            glass_drops,
            shadow,
            prepass,
            draw,
            cube_draw,
            cube_sky,
            ao_pre,
        })
    }

    // ---- scene arrays -------------------------------------------------------

    /// The most elements array `a` can hold: a storage buffer binding reaches
    /// 4 GiB - 1 bytes at most (`maxStorageBufferRange` on current drivers), and a
    /// larger array would read as garbage past that. The vertex array is bound as
    /// `VERT_PAGES` such bindings. The draw array is also held to what the indirect
    /// commands (`BUCKETS` slots of 24 bytes per draw, one binding) can follow.
    pub fn arena_limit(a: usize) -> u32 {
        let one = u64::from(u32::MAX) / ELEM[a];
        (match a {
            A_VERT => u64::from(VERT_PAGE) * u64::from(VERT_PAGES),
            A_DRAW => one.min((u64::from(u32::MAX) / 24 - mirrors::EXTRA_CMDS) / BUCKETS),
            _ => one,
        }) as u32
    }

    /// Elements of a sparse array: [`Self::arena_limit`] held to whole 64 KiB, so the
    /// size the driver rounds up to still fits one binding.
    fn sparse_cap(a: usize) -> u32 {
        if a == A_VERT {
            return VERT_PAGE * VERT_PAGES;
        }
        ((u64::from(u32::MAX) & !0xffff) / ELEM[a]) as u32
    }

    /// Grows every scene array to at least `reserve`, so later chunks fit without a grow.
    pub fn reserve_arenas(&mut self, reserve: &ArenaReserve) -> Result<()> {
        for (a, &want) in reserve.as_array().iter().enumerate() {
            let want = want.min(Self::arena_limit(a));
            if self.arenas[a].sparse.is_some() {
                // Address range only: no memory is taken and nothing is copied.
                self.arenas[a].ranges.grow(want.min(Self::sparse_cap(a)));
            } else if self.arenas[a].ranges.cap() < want {
                self.grow_arena(a, want)?;
            }
        }
        self.flush_uploads()
    }

    /// Replaces an array by a larger one. The old contents are copied over on
    /// the GPU by the next submit; the old buffer is freed after it.
    fn grow_arena(&mut self, a: usize, cap: u32) -> Result<()> {
        wts_trace::zone!("grow scene array");
        let new = self.ctx.buffer(
            u64::from(cap) * ELEM[a],
            Self::arena_usage(a),
            MemoryLocation::GpuOnly,
            ARENA_NAME[a],
        )?;
        let arena = &mut self.arenas[a];
        let live = u64::from(arena.ranges.high_water()) * ELEM[a];
        let old = std::mem::replace(&mut arena.buf, new);
        if live > 0 {
            self.grow_copies.push((old.buf, arena.buf.buf, live));
        }
        self.deferred.push(old);
        arena.ranges.grow(cap);
        if a == A_DRAW {
            // Free draw slots are all zero: clear everything past the copied part.
            self.fills.push((live, u64::from(cap) * ELEM[a] - live));
            let cmds = self.ctx.buffer(
                (BUCKETS * u64::from(cap) + mirrors::EXTRA_CMDS) * 24,
                vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::INDIRECT_BUFFER,
                MemoryLocation::GpuOnly,
                "commands",
            )?;
            self.deferred.push(std::mem::replace(&mut self.cmds, cmds));
        }
        self.write_buffer_descriptors();
        Ok(())
    }

    /// A free range of `n` elements; grows the array when none is left.
    fn alloc_range(&mut self, a: usize, n: u32, min_cap: u32) -> Result<u32> {
        self.alloc_range_at(a, n, min_cap, false)
    }

    /// [`Renderer::alloc_range`]; `back` takes the range from the end of the free space.
    pub(crate) fn alloc_range_at(
        &mut self,
        a: usize,
        n: u32,
        min_cap: u32,
        back: bool,
    ) -> Result<u32> {
        let take = |r: &mut Ranges| if back { r.alloc_back(n) } else { r.alloc(n) };
        let sparse = self.arenas[a].sparse.is_some();
        let mut start = take(&mut self.arenas[a].ranges);
        if start.is_none() {
            let r = &self.arenas[a].ranges;
            let need = u64::from(r.high_water()) + u64::from(n);
            let cap = if r.cap() == 0 {
                need.max(u64::from(min_cap))
            } else {
                need.max(u64::from(r.cap()) * 2).max(u64::from(min_cap))
            };
            let limit = u64::from(if sparse {
                Self::sparse_cap(a)
            } else {
                Self::arena_limit(a)
            });
            let limit = if a == A_VERT {
                limit.min(self.vert_cap)
            } else {
                limit
            };
            if need > limit {
                bail!(
                    "scene array {} is full: {need} elements needed, {limit} fit in what its storage buffer bindings can span",
                    ARENA_NAME[a]
                );
            }
            let cap = cap.min(limit);
            if sparse {
                // The buffer already spans the limit: only the free list grows, nothing is copied.
                self.arenas[a].ranges.grow(cap as u32);
            } else {
                self.grow_arena(a, cap as u32)?;
                self.arena_grows += 1;
            }
            start = take(&mut self.arenas[a].ranges);
        }
        let start =
            start.ok_or_else(|| anyhow::anyhow!("scene array {} is full", ARENA_NAME[a]))?;
        if let Some(s) = self.arenas[a].sparse.as_mut() {
            if let Err(e) =
                self.ctx
                    .sparse_commit(s, u64::from(start) * ELEM[a], u64::from(n) * ELEM[a])
            {
                self.arenas[a].ranges.free(start, n);
                return Err(e);
            }
        }
        Ok(start)
    }

    // ---- textures -----------------------------------------------------------

    /// An image holding mips `base..` of `t`.
    fn tex_image(&mut self, t: &CookedTexture, base: u32) -> Result<Img> {
        self.ctx.image(
            &vk::ImageCreateInfo::default()
                .image_type(vk::ImageType::TYPE_2D)
                .format(vk_format(t.format, t.srgb))
                .extent(vk::Extent3D {
                    width: (t.width >> base).max(1),
                    height: (t.height >> base).max(1),
                    depth: 1,
                })
                .mip_levels(t.mips.len() as u32 - base)
                .array_layers(1)
                .samples(vk::SampleCountFlags::TYPE_1)
                .usage(vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST),
            vk::ImageAspectFlags::COLOR,
            "texture",
        )
    }

    fn tex_write_descriptor(&self, slot: u32, view: vk::ImageView) {
        let info = [vk::DescriptorImageInfo::default()
            .image_view(view)
            .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
        let write = [vk::WriteDescriptorSet::default()
            .dst_set(self.set)
            .dst_binding(18)
            .dst_array_element(slot)
            .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
            .image_info(&info)];
        unsafe { self.ctx.device.update_descriptor_sets(&write, &[]) };
    }

    /// The bindless slot of a texture, created and queued for upload when new.
    /// `NO_TEXTURE` when every slot is taken. `base` is the first mip to put on
    /// the GPU for a streamed texture; `None` pins the whole chain.
    pub(crate) fn tex_acquire(
        &mut self,
        key: u64,
        t: &Arc<CookedTexture>,
        base: Option<u32>,
    ) -> Result<u32> {
        if let Some(&slot) = self.tex_ids.get(&key) {
            self.tex[slot as usize].as_mut().unwrap().refs += 1;
            return Ok(slot);
        }
        if t.mips.is_empty() || t.width == 0 || t.height == 0 {
            return Ok(NO_TEXTURE);
        }
        if self.tex_free.is_empty() && self.tex.len() as u32 >= self.tex_slots {
            self.dropped_textures += 1;
            return Ok(NO_TEXTURE);
        }
        let max_base = shared::max_base(t);
        let first = base.unwrap_or(0).min(max_base);
        let img = self.tex_image(t, first)?;
        let slot = self.tex_free.pop().unwrap_or_else(|| {
            self.tex.push(None);
            self.tex.len() as u32 - 1
        });
        self.tex_write_descriptor(slot, img.view);
        let full: u64 = t.mips.iter().map(|m| m.len() as u64).sum();
        let bytes = shared::mip_bytes(t, first);
        // Streamed textures the source can read again drop their pixels once uploaded (pinned whole-scene ones are keyed by address).
        let shell = (base.is_some() && self.tex_source.as_ref().is_some_and(|s| s.has(key)))
            .then(|| shared::shell_of(t));
        self.tex[slot as usize] = Some(TexEntry {
            img,
            refs: 1,
            bytes,
            tex: t.clone(),
            key,
            full,
            base: first,
            max_base,
            pinned: base.is_none(),
            dist: f32::INFINITY,
            seq: self.next_seq,
            pending: None,
            shell,
            want: None,
        });
        self.tex_ids.insert(key, slot);
        self.tex_bytes += bytes;
        let image = self.tex[slot as usize].as_ref().unwrap().img.image;
        self.push_job(
            NO_CHUNK,
            bytes,
            JobKind::Tex {
                slot,
                tex: t.clone(),
                image,
                base: first,
                mip: first,
                row: 0,
                started: false,
                swap: false,
            },
        );
        Ok(slot)
    }

    pub(crate) fn tex_release(&mut self, slot: u32) {
        let e = self.tex[slot as usize].as_mut().unwrap();
        e.refs -= 1;
        if e.refs > 0 {
            return;
        }
        let e = self.tex[slot as usize].take().unwrap();
        self.tex_ids.remove(&e.key);
        self.tex_bytes -= e.bytes;
        // An upload may still be queued.
        if e.seq > self.done_seq {
            self.cancel_jobs(|j| matches!(&j.kind, JobKind::Tex { slot: s, .. } if *s == slot));
        }
        self.tex_swaps.retain(|s| *s != slot);
        self.ctx.free_image(e.img);
        if let Some((img, _, _)) = e.pending {
            self.ctx.free_image(img);
        }
        self.trash(Garbage::Texture(e.tex));
        self.tex_free.push(slot);
    }

    /// Replacement images whose upload has finished take over their slots.
    /// Only between frames: the frame before has been waited for.
    fn apply_tex_swaps(&mut self) {
        while let Some(slot) = self.tex_swaps.pop() {
            let Some(e) = self.tex[slot as usize].as_mut() else {
                continue;
            };
            let Some((img, base, bytes)) = e.pending.take() else {
                continue;
            };
            let old = std::mem::replace(&mut e.img, img);
            self.tex_bytes = self.tex_bytes - e.bytes + bytes;
            e.bytes = bytes;
            e.base = base;
            let view = e.img.view;
            self.tex_write_descriptor(slot, view);
            self.ctx.free_image(old);
        }
    }

    pub(crate) fn push_job(&mut self, chunk: u32, bytes: u64, kind: JobKind) {
        self.queue.push_back(Job {
            seq: self.next_seq,
            chunk,
            bytes,
            kind,
        });
        self.next_seq += 1;
        self.queued_bytes += bytes;
    }

    /// Hands a spent payload to the caller's garbage list, or frees it here.
    pub(crate) fn trash(&mut self, g: Garbage) {
        if self.config.defer_drops {
            self.garbage.push(g);
        }
    }

    fn discard(&mut self, kind: JobKind) {
        match kind {
            JobKind::Buffer { data, .. }
            | JobKind::Inst { data, .. }
            | JobKind::Draws { data, .. } => self.trash(Garbage::Flat(data)),
            JobKind::Tex { tex, .. } => self.trash(Garbage::Texture(tex)),
            _ => {}
        }
    }

    /// Cancels every queued job `hit` picks. The slots stay in the queue as
    /// empty jobs, so nothing is shifted.
    pub(crate) fn cancel_jobs(&mut self, hit: impl Fn(&Job) -> bool) {
        for i in 0..self.queue.len() {
            if hit(&self.queue[i]) {
                let job = &mut self.queue[i];
                let bytes = std::mem::take(&mut job.bytes);
                let kind = std::mem::replace(&mut job.kind, JobKind::Cancelled);
                self.queued_bytes = self.queued_bytes.saturating_sub(bytes);
                self.discard(kind);
            }
        }
    }

    // ---- chunks -------------------------------------------------------------

    /// Places `flat` in free ranges of the scene arrays and acquires its
    /// textures. On error everything taken so far is given back.
    fn place(
        &mut self,
        flat: &Flat,
        reserve: [u32; 8],
    ) -> Result<([(u32, u32); 8], Vec<u32>, Vec<u32>)> {
        let counts = [
            flat.vertices.len() / 24,
            flat.indices.len(),
            flat.meshlets.len() / 48,
            flat.meshlet_vertices.len(),
            flat.meshlet_triangles.len(),
            flat.draws.len(),
            flat.instances.len(),
            flat.materials.len(),
        ];
        let mut ranges = [(0u32, 0u32); 8];
        let mut slots = Vec::with_capacity(flat.textures.len());
        let mut held = Vec::with_capacity(flat.textures.len());
        let mut failed = None;
        for a in 0..8 {
            match self.alloc_range(a, counts[a] as u32, reserve[a]) {
                Ok(start) => ranges[a] = (start, counts[a] as u32),
                Err(e) => {
                    failed = Some(e);
                    break;
                }
            }
        }
        if failed.is_none() {
            for t in &flat.textures {
                match self.tex_acquire(Arc::as_ptr(t) as u64, t, None) {
                    Ok(slot) => {
                        slots.push(slot);
                        if slot != NO_TEXTURE {
                            held.push(slot);
                        }
                    }
                    Err(e) => {
                        failed = Some(e);
                        break;
                    }
                }
            }
        }
        if let Some(e) = failed {
            for a in 0..8 {
                self.arenas[a].ranges.free(ranges[a].0, ranges[a].1);
            }
            for slot in held {
                self.tex_release(slot);
            }
            self.sync_done();
            return Err(e);
        }
        Ok((ranges, slots, held))
    }

    /// Adds one sector's content while frames keep rendering. Returns at once:
    /// the data is copied to the GPU in slices over the next frames and the
    /// chunk appears when the last slice is in ([`Renderer::chunk_ready`]).
    ///
    /// `flat` must come from [`scene::flatten_chunk`] or [`scene::assemble`]
    /// with the sector origin: instance positions are sector-local. The
    /// chunk's offset from the camera is computed in 64-bit every frame.
    pub fn add_chunk(&mut self, sector: SectorId, mut flat: Flat) -> Result<ChunkId> {
        wts_trace::zone!("add chunk");
        let slot = match self.chunk_free.pop() {
            Some(s) => s,
            None => {
                if self.chunks.len() as u32 >= MAX_CHUNKS {
                    bail!("more than {MAX_CHUNKS} chunks");
                }
                self.chunks.push(None);
                self.chunks.len() as u32 - 1
            }
        };
        let reserve = self.config.reserve.unwrap_or_default().as_array();
        let (ranges, slots, textures) = match self.place(&flat, reserve) {
            Ok(p) => p,
            Err(e) => {
                self.chunk_free.push(slot);
                return Err(e);
            }
        };
        // Indices inside the chunk become indices into the shared arrays.
        for m in &mut flat.materials {
            for k in [0, 2, 3] {
                if m.m[k] != NO_TEXTURE {
                    m.m[k] = slots.get(m.m[k] as usize).copied().unwrap_or(NO_TEXTURE);
                }
            }
            if m.n[0] != NO_TEXTURE {
                m.n[0] = slots.get(m.n[0] as usize).copied().unwrap_or(NO_TEXTURE);
            }
        }
        for i in &mut flat.instances {
            i.lo = [0.0, 0.0, 0.0, (slot + 1) as f32];
        }
        for d in &mut flat.draws {
            d.a[0] += ranges[A_INST].0;
            d.a[1] += ranges[A_MAT].0;
            d.a[2] += ranges[A_VERT].0;
            d.a[3] += ranges[A_INDEX].0;
            d.b[0] += ranges[A_MESHLET].0;
            d.b[1] += ranges[A_MVERT].0;
            d.b[2] += ranges[A_MTRI].0;
        }
        let info = flat_info(&flat);
        let data = Arc::new(flat);
        for a in UPLOAD_ORDER {
            let bytes = arena_bytes(&data, a).len() as u64;
            if bytes > 0 {
                self.push_job(
                    slot,
                    bytes,
                    JobKind::Buffer {
                        arena: a,
                        dst: u64::from(ranges[a].0) * ELEM[a],
                        data: data.clone(),
                        done: 0,
                    },
                );
            }
        }
        self.generation += 1;
        self.chunks[slot as usize] = Some(Chunk {
            generation: self.generation,
            sector: Some(sector),
            ranges,
            textures,
            meshes: Vec::new(),
            mats: Vec::new(),
            bases: Vec::new(),
            mat_index: Vec::new(),
            ready_seq: self.next_seq - 1,
            visible: false,
            info,
        });
        Ok(ChunkId {
            slot,
            generation: self.generation,
        })
    }

    /// Takes a chunk out. It is not drawn from the next frame on, and its
    /// array ranges and textures are free for the next chunk at once.
    pub fn remove_chunk(&mut self, id: ChunkId) -> bool {
        wts_trace::zone!("remove chunk");
        let Some(entry) = self.chunks.get_mut(id.slot as usize) else {
            return false;
        };
        if entry.as_ref().is_none_or(|c| c.generation != id.generation) {
            return false;
        }
        let chunk = entry.take().unwrap();
        self.release(chunk, id.slot);
        self.chunk_free.push(id.slot);
        true
    }

    fn release(&mut self, mut chunk: Chunk, slot: u32) {
        if slot != NO_CHUNK {
            self.cancel_jobs(|j| j.chunk == slot);
            if let Some(i) = self.incoming.iter().position(|i| i.slot == slot) {
                let inc = self.incoming.remove(i).unwrap();
                self.trash(Garbage::Spent(inc.payload));
            }
            if let Some(i) = self.parked.iter().position(|i| i.slot == slot) {
                let inc = self.parked.swap_remove(i);
                self.trash(Garbage::Spent(inc.payload));
            }
        }
        let (first, n) = chunk.ranges[A_DRAW];
        if n > 0 {
            self.fills
                .push((u64::from(first) * ELEM[A_DRAW], u64::from(n) * ELEM[A_DRAW]));
        }
        for a in 0..8 {
            self.arenas[a]
                .ranges
                .free(chunk.ranges[a].0, chunk.ranges[a].1);
        }
        for t in chunk.textures.drain(..) {
            self.tex_release(t);
        }
        // Shared meshes and materials are given back over the next frames.
        if !chunk.meshes.is_empty() || !chunk.mats.is_empty() {
            self.outgoing.push_back(Outgoing {
                meshes: std::mem::take(&mut chunk.meshes),
                mats: std::mem::take(&mut chunk.mats),
            });
        }
        self.space_freed = true;
        self.trash(Garbage::Tables(
            std::mem::take(&mut chunk.bases),
            std::mem::take(&mut chunk.mat_index),
        ));
        self.sync_done();
    }

    /// With an empty queue every job ever issued is done or cancelled.
    fn sync_done(&mut self) {
        if self.queue.is_empty() {
            self.done_seq = self.next_seq - 1;
            self.queued_bytes = 0;
        }
    }

    /// Removes the whole scene and every chunk.
    pub fn clear(&mut self) {
        if let Some(c) = self.legacy.take() {
            self.release(c, NO_CHUNK);
        }
        for slot in 0..self.chunks.len() {
            if let Some(c) = self.chunks[slot].take() {
                self.release(c, slot as u32);
                self.chunk_free.push(slot as u32);
            }
        }
        self.pump_streaming(f32::INFINITY);
        self.dropped_textures = 0;
        self.casc_valid = 0;
    }

    /// Replaces everything by one static scene and waits for its upload.
    pub fn set_scene(&mut self, flat: &Flat) -> Result<()> {
        wts_trace::zone!("upload scene");
        self.clear();
        let (ranges, slots, textures) = self.place(flat, [0; 8])?;
        // Pending clears and grow copies first, then the arrays, then the textures.
        self.flush_transfers(false)?;
        let mats: Vec<gpu_types::Material> = flat
            .materials
            .iter()
            .map(|m| {
                let mut m = *m;
                for k in [0, 2, 3] {
                    if m.m[k] != NO_TEXTURE {
                        m.m[k] = slots.get(m.m[k] as usize).copied().unwrap_or(NO_TEXTURE);
                    }
                }
                if m.n[0] != NO_TEXTURE {
                    m.n[0] = slots.get(m.n[0] as usize).copied().unwrap_or(NO_TEXTURE);
                }
                m
            })
            .collect();
        let mut draws = flat.draws.clone();
        if ranges.iter().any(|r| r.0 != 0) {
            for d in &mut draws {
                d.a[0] += ranges[A_INST].0;
                d.a[1] += ranges[A_MAT].0;
                d.a[2] += ranges[A_VERT].0;
                d.a[3] += ranges[A_INDEX].0;
                d.b[0] += ranges[A_MESHLET].0;
                d.b[1] += ranges[A_MVERT].0;
                d.b[2] += ranges[A_MTRI].0;
            }
        }
        for a in UPLOAD_ORDER {
            let bytes = match a {
                A_MAT => bytemuck::cast_slice(&mats),
                A_DRAW => bytemuck::cast_slice(&draws),
                _ => arena_bytes(flat, a),
            };
            self.upload_now(a, ranges[a].0, bytes)?;
        }
        self.flush_transfers(true)?;
        self.legacy = Some(Chunk {
            generation: 0,
            sector: None,
            ranges,
            textures,
            meshes: Vec::new(),
            mats: Vec::new(),
            bases: Vec::new(),
            mat_index: Vec::new(),
            ready_seq: 0,
            visible: true,
            info: flat_info(flat),
        });
        Ok(())
    }

    fn submit_wait(&mut self) -> Result<()> {
        self.submit()?;
        self.wait_submitted()
    }

    /// Hands the recorded frame to the GPU and returns at once.
    fn submit(&mut self) -> Result<()> {
        // Sparse binds asked for since the last submit go first; this submit runs after them.
        self.ctx.sparse_flush()?;
        let bound = self.ctx.sparse_take_wait();
        let d = &self.ctx.device;
        unsafe {
            d.reset_fences(&[self.fence])?;
            let started = self.pass_timer.is_some().then(Instant::now);
            let (cbs, stages) = ([self.cb], [vk::PipelineStageFlags::ALL_COMMANDS]);
            let mut info = vk::SubmitInfo::default().command_buffers(&cbs);
            if let Some(s) = bound.as_ref() {
                info = info
                    .wait_semaphores(std::slice::from_ref(s))
                    .wait_dst_stage_mask(&stages);
            }
            d.queue_submit(self.ctx.queue, &[info], self.fence)?;
            if let (Some(t), Some(at)) = (&self.pass_timer, started) {
                t.submit_ms.set(at.elapsed().as_secs_f64() * 1e3);
            }
        }
        Ok(())
    }

    /// Waits until the GPU has finished the frame given by [`Self::submit`].
    fn wait_submitted(&self) -> Result<()> {
        wts_trace::load_zone!("gpu submit + wait");
        unsafe {
            self.ctx
                .device
                .wait_for_fences(&[self.fence], true, u64::MAX)?
        };
        Ok(())
    }

    /// Hands back the memory of sparse-array pages that have held nothing since the
    /// sweep before. Only with the GPU idle.
    fn trim_arenas(&mut self) -> Result<()> {
        for a in 0..8 {
            let Arena { ranges, sparse, .. } = &mut self.arenas[a];
            let Some(s) = sparse.as_mut() else { continue };
            let (elem, cap) = (ELEM[a], u64::from(ranges.cap()));
            let ranges = &*ranges;
            self.ctx.sparse_trim(s, TRIM_KEEP, |offset, bytes| {
                let (first, end) = (offset / elem, (offset + bytes).div_ceil(elem).min(cap));
                first >= end || ranges.is_free(first as u32, (end - first) as u32)
            });
        }
        // Now, so a page taken here and wanted again next frame is unbound before it is bound.
        self.ctx.sparse_flush()
    }

    fn free_deferred(&mut self) {
        self.ctx.sparse_settle();
        while let Some(b) = self.deferred.pop() {
            self.ctx.free_buffer(b);
        }
    }

    /// Copies `bytes` into an array now, in staging-sized pieces.
    fn upload_now(&mut self, a: usize, first: u32, bytes: &[u8]) -> Result<()> {
        let mut done = 0usize;
        while done < bytes.len() {
            let n = (bytes.len() - done).min(STAGING as usize);
            self.staging.mapped()[..n].copy_from_slice(&bytes[done..done + n]);
            let d = &self.ctx.device;
            unsafe {
                d.reset_command_buffer(self.cb, vk::CommandBufferResetFlags::empty())?;
                d.begin_command_buffer(
                    self.cb,
                    &vk::CommandBufferBeginInfo::default()
                        .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                )?;
                let region = [vk::BufferCopy::default()
                    .dst_offset(u64::from(first) * ELEM[a] + done as u64)
                    .size(n as u64)];
                d.cmd_copy_buffer(self.cb, self.staging.buf, self.arenas[a].buf.buf, &region);
                d.end_command_buffer(self.cb)?;
            }
            self.submit_wait()?;
            done += n;
        }
        Ok(())
    }

    /// Finishes every queued upload now, without drawing. For loading screens and tests.
    pub fn flush_uploads(&mut self) -> Result<()> {
        self.pump_streaming(f32::INFINITY);
        if self.flush_staging.is_none() && !self.queue.is_empty() {
            // Without it (no memory for it) the flush goes through the small buffer, as before.
            self.flush_staging = self
                .ctx
                .buffer(
                    FLUSH_STAGING,
                    vk::BufferUsageFlags::TRANSFER_SRC,
                    MemoryLocation::CpuToGpu,
                    "flush staging",
                )
                .ok();
        }
        if let Some(big) = &mut self.flush_staging {
            std::mem::swap(&mut self.staging, big);
        }
        let done = self.flush_transfers(true);
        if let Some(big) = &mut self.flush_staging {
            std::mem::swap(&mut self.staging, big);
        }
        done
    }

    fn flush_transfers(&mut self, uploads: bool) -> Result<()> {
        while !self.fills.is_empty()
            || !self.grow_copies.is_empty()
            || (uploads && !self.queue.is_empty())
        {
            unsafe {
                self.ctx
                    .device
                    .reset_command_buffer(self.cb, vk::CommandBufferResetFlags::empty())?;
                self.ctx.device.begin_command_buffer(
                    self.cb,
                    &vk::CommandBufferBeginInfo::default()
                        .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                )?;
            }
            self.record_transfers(if uploads { u64::MAX } else { 0 });
            unsafe { self.ctx.device.end_command_buffer(self.cb)? };
            self.submit_wait()?;
        }
        self.free_deferred();
        self.apply_tex_swaps();
        self.update_visibility();
        Ok(())
    }

    /// Records the pending array copies and clears, then upload slices from
    /// the front of the queue until `budget` bytes of staging are used.
    fn record_transfers(&mut self, budget: u64) {
        let mut load = wts_trace::load::scope("upload: copy to staging");
        let mut tex_moved = 0u64;
        let started = Instant::now();
        let d = &self.ctx.device;
        let cb = self.cb;
        let budget = budget.min(self.staging.size);
        unsafe {
            let xfer = (
                vk::PipelineStageFlags2::COPY | vk::PipelineStageFlags2::CLEAR,
                vk::AccessFlags2::TRANSFER_WRITE | vk::AccessFlags2::TRANSFER_READ,
            );
            for at in 0..self.grow_copies.len() {
                let (old, new, bytes) = self.grow_copies[at];
                // An array that grew twice since the last submit is copied on twice: the second
                // copy reads what the first wrote, so the first must be finished.
                if self.grow_copies[..at].iter().any(|c| c.1 == old) {
                    barrier(d, cb, xfer, xfer);
                    if std::env::var_os("WTS_GROW_LOG").is_some() {
                        eprintln!("wts-render: chained grow copy");
                    }
                }
                d.cmd_copy_buffer(cb, old, new, &[vk::BufferCopy::default().size(bytes)]);
            }
            self.grow_copies.clear();
            if !self.fills.is_empty() {
                // The clears follow the copies into the same array.
                barrier(d, cb, xfer, xfer);
                for (offset, bytes) in self.fills.drain(..) {
                    d.cmd_fill_buffer(cb, self.arenas[A_DRAW].buf.buf, offset, bytes, 0);
                }
                // A new chunk's draws may land on a range cleared just above.
                let xfer = (
                    vk::PipelineStageFlags2::COPY | vk::PipelineStageFlags2::CLEAR,
                    vk::AccessFlags2::TRANSFER_WRITE,
                );
                barrier(d, cb, xfer, xfer);
            }
        }
        let mut used = 0u64;
        let stage = self.staging.buf;
        while let Some(mut job) = self.queue.pop_front() {
            let before = used;
            let finished = match &mut job.kind {
                JobKind::Cancelled => true,
                JobKind::Buffer {
                    arena,
                    dst,
                    data,
                    done,
                } => {
                    let bytes = arena_bytes(data, *arena);
                    let elem = ELEM[*arena];
                    let n =
                        (budget.saturating_sub(used) / elem * elem).min(bytes.len() as u64 - *done);
                    if n > 0 {
                        self.staging.mapped()[used as usize..(used + n) as usize]
                            .copy_from_slice(&bytes[*done as usize..(*done + n) as usize]);
                        let region = [vk::BufferCopy::default()
                            .src_offset(used)
                            .dst_offset(*dst + *done)
                            .size(n)];
                        unsafe {
                            d.cmd_copy_buffer(cb, stage, self.arenas[*arena].buf.buf, &region)
                        };
                        *done += n;
                        used += n;
                    }
                    *done == bytes.len() as u64
                }
                JobKind::Mesh { slot, part, done } => {
                    let e = self.meshes[*slot as usize].as_ref().unwrap();
                    let mesh = e
                        .data
                        .as_ref()
                        .expect("mesh data is kept until its upload finishes")
                        .mesh();
                    loop {
                        if *part as usize == shared::MESH_PARTS {
                            break true;
                        }
                        // The last part is the vertex extras, which follow the vertices in their array.
                        let (range, skip) = if *part as usize == shared::MESH_ARENAS.len() {
                            (0, mesh.vertices.len() as u64)
                        } else {
                            (*part as usize, 0)
                        };
                        let a = shared::MESH_ARENAS[range];
                        let bytes = shared::mesh_part(mesh, *part as usize);
                        let elem = ELEM[a];
                        let n = (budget.saturating_sub(used) / elem * elem)
                            .min(bytes.len() as u64 - *done);
                        if n > 0 {
                            self.staging.mapped()[used as usize..(used + n) as usize]
                                .copy_from_slice(&bytes[*done as usize..(*done + n) as usize]);
                            let region = [vk::BufferCopy::default()
                                .src_offset(used)
                                .dst_offset((u64::from(e.ranges[range].0) + skip) * elem + *done)
                                .size(n)];
                            unsafe {
                                d.cmd_copy_buffer(cb, stage, self.arenas[a].buf.buf, &region)
                            };
                            *done += n;
                            used += n;
                        }
                        if *done < bytes.len() as u64 {
                            break false;
                        }
                        *part += 1;
                        *done = 0;
                    }
                }
                JobKind::Mat { slot } => {
                    let e = self.mats[*slot as usize].as_ref().unwrap();
                    let elem = ELEM[A_MAT];
                    if budget.saturating_sub(used) < elem {
                        false
                    } else {
                        self.staging.mapped()[used as usize..(used + elem) as usize]
                            .copy_from_slice(bytemuck::bytes_of(&e.value));
                        let region = [vk::BufferCopy::default()
                            .src_offset(used)
                            .dst_offset(u64::from(e.element) * elem)
                            .size(elem)];
                        unsafe {
                            d.cmd_copy_buffer(cb, stage, self.arenas[A_MAT].buf.buf, &region)
                        };
                        used += elem;
                        true
                    }
                }
                JobKind::Inst { chunk, data, done } => {
                    let first = self.chunks[*chunk as usize].as_ref().unwrap().ranges[A_INST].0;
                    let tag = (*chunk + 1) as f32;
                    let elem = ELEM[A_INST];
                    let total = data.instances.len() as u32;
                    let n =
                        (budget.saturating_sub(used) / elem).min(u64::from(total - *done)) as u32;
                    if n > 0 {
                        let size = u64::from(n) * elem;
                        let out = &mut self.staging.mapped()[used as usize..(used + size) as usize];
                        for (o, inst) in out
                            .chunks_exact_mut(elem as usize)
                            .zip(&data.instances[*done as usize..(*done + n) as usize])
                        {
                            let mut v = *inst;
                            v.lo = [0.0, 0.0, 0.0, tag];
                            o.copy_from_slice(bytemuck::bytes_of(&v));
                        }
                        let region = [vk::BufferCopy::default()
                            .src_offset(used)
                            .dst_offset(u64::from(first + *done) * elem)
                            .size(size)];
                        unsafe {
                            d.cmd_copy_buffer(cb, stage, self.arenas[A_INST].buf.buf, &region)
                        };
                        *done += n;
                        used += size;
                    }
                    *done == total
                }
                JobKind::Draws { chunk, data, done } => {
                    let c = self.chunks[*chunk as usize].as_ref().unwrap();
                    let (first, inst0) = (c.ranges[A_DRAW].0, c.ranges[A_INST].0);
                    let elem = ELEM[A_DRAW];
                    let total = data.draws.len() as u32;
                    let n =
                        (budget.saturating_sub(used) / elem).min(u64::from(total - *done)) as u32;
                    if n > 0 {
                        let size = u64::from(n) * elem;
                        let out = &mut self.staging.mapped()[used as usize..(used + size) as usize];
                        for (o, item) in out
                            .chunks_exact_mut(elem as usize)
                            .zip(&data.draws[*done as usize..(*done + n) as usize])
                        {
                            // Chunk-local numbers become places in the shared arrays.
                            let mut v = *item;
                            let b = c.bases[v.a[3] as usize];
                            v.a[0] += inst0;
                            v.a[1] = c.mat_index[v.a[1] as usize];
                            v.a[2] += b[0];
                            v.a[3] = b[1];
                            v.b[0] = b[2];
                            v.b[1] = b[3];
                            v.b[2] = b[4];
                            o.copy_from_slice(bytemuck::bytes_of(&v));
                        }
                        let region = [vk::BufferCopy::default()
                            .src_offset(used)
                            .dst_offset(u64::from(first + *done) * elem)
                            .size(size)];
                        unsafe {
                            d.cmd_copy_buffer(cb, stage, self.arenas[A_DRAW].buf.buf, &region)
                        };
                        *done += n;
                        used += size;
                    }
                    *done == total
                }
                JobKind::Tex {
                    tex,
                    image,
                    base,
                    mip,
                    row,
                    started,
                    ..
                } => {
                    let image = *image;
                    let (bd, bpb) = block(tex.format);
                    let xfer = (
                        vk::PipelineStageFlags2::COPY,
                        vk::AccessFlags2::TRANSFER_WRITE,
                    );
                    let mut finished = false;
                    loop {
                        let level = *mip as usize;
                        let (w, h) = ((tex.width >> level).max(1), (tex.height >> level).max(1));
                        let row_bytes = u64::from(w.div_ceil(bd)) * bpb;
                        let rows = h.div_ceil(bd);
                        // Copies start on a 16-byte boundary (covers every block size).
                        let at = used.div_ceil(16) * 16;
                        let fit = (budget.saturating_sub(at) / row_bytes)
                            .min(u64::from(rows - *row)) as u32;
                        if fit == 0 {
                            break;
                        }
                        let src = &tex.mips[level];
                        let from = (u64::from(*row) * row_bytes) as usize;
                        let n = ((u64::from(fit) * row_bytes) as usize)
                            .min(src.len().saturating_sub(from));
                        self.staging.mapped()[at as usize..at as usize + n]
                            .copy_from_slice(&src[from..from + n]);
                        if !*started {
                            let none = (vk::PipelineStageFlags2::NONE, vk::AccessFlags2::NONE);
                            image_barrier(
                                d,
                                cb,
                                image,
                                vk::ImageAspectFlags::COLOR,
                                vk::ImageLayout::UNDEFINED,
                                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                                none,
                                xfer,
                            );
                            *started = true;
                        }
                        let y = *row * bd;
                        let region = [vk::BufferImageCopy::default()
                            .buffer_offset(at)
                            .image_subresource(
                                vk::ImageSubresourceLayers::default()
                                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                                    .mip_level(*mip - *base)
                                    .layer_count(1),
                            )
                            .image_offset(vk::Offset3D {
                                x: 0,
                                y: y as i32,
                                z: 0,
                            })
                            .image_extent(vk::Extent3D {
                                width: w,
                                height: (fit * bd).min(h - y),
                                depth: 1,
                            })];
                        unsafe {
                            d.cmd_copy_buffer_to_image(
                                cb,
                                stage,
                                image,
                                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                                &region,
                            )
                        };
                        used = at + u64::from(fit) * row_bytes;
                        *row += fit;
                        if *row == rows {
                            *row = 0;
                            *mip += 1;
                            if *mip as usize == tex.mips.len() {
                                finished = true;
                                break;
                            }
                        }
                    }
                    if finished {
                        image_barrier(
                            d,
                            cb,
                            image,
                            vk::ImageAspectFlags::COLOR,
                            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                            xfer,
                            (
                                vk::PipelineStageFlags2::FRAGMENT_SHADER,
                                vk::AccessFlags2::SHADER_SAMPLED_READ,
                            ),
                        );
                    }
                    finished
                }
            };
            let moved = used - before;
            if matches!(job.kind, JobKind::Tex { .. }) {
                tex_moved += moved;
            }
            load.set(0, used);
            load.set(1, tex_moved);
            job.bytes = job.bytes.saturating_sub(moved);
            self.queued_bytes = self.queued_bytes.saturating_sub(moved);
            if !finished {
                self.queue.push_front(job);
                break;
            }
            self.done_seq = job.seq;
            match job.kind {
                JobKind::Buffer { data, .. }
                | JobKind::Inst { data, .. }
                | JobKind::Draws { data, .. } => {
                    if self.config.defer_drops {
                        self.garbage.push(Garbage::Flat(data));
                    }
                }
                JobKind::Mesh { slot, .. } => {
                    // Copied into the staging buffer: the CPU arrays are not needed again.
                    if let Some(d) = self.meshes[slot as usize]
                        .as_mut()
                        .and_then(|e| e.data.take())
                    {
                        if self.config.defer_drops {
                            self.garbage.push(Garbage::Mesh(d));
                        }
                    }
                }
                JobKind::Tex {
                    slot, swap, tex, ..
                } => {
                    if swap {
                        self.tex_swaps.push(slot);
                    }
                    // Copied into the staging buffer: a texture the source can load again keeps no pixels.
                    if let Some(e) = self.tex[slot as usize].as_mut()
                        && let Some(shell) = &e.shell
                    {
                        let old = std::mem::replace(&mut e.tex, shell.clone());
                        if self.config.defer_drops {
                            self.garbage.push(Garbage::Texture(old));
                        }
                    }
                    if self.config.defer_drops {
                        self.garbage.push(Garbage::Texture(tex));
                    }
                }
                _ => {}
            }
        }
        if self.queue.is_empty() {
            self.done_seq = self.next_seq - 1;
            self.queued_bytes = 0;
        }
        self.upload_ms += started.elapsed().as_secs_f64() * 1e3;
    }

    /// Chunks whose last slice was recorded become visible.
    fn update_visibility(&mut self) {
        let done = self.done_seq;
        for c in self.chunks.iter_mut().flatten() {
            if !c.visible && c.ready_seq <= done {
                c.visible = true;
            }
        }
    }

    /// Each chunk's origin minus the camera, in 64-bit, stored as 32-bit.
    fn write_chunk_offsets(&mut self, cam: &Camera) {
        let camera = WorldPos(DVec3::from_array(cam.position));
        let out: &mut [[f32; 4]] =
            bytemuck::cast_slice_mut(&mut self.chunk_buf.mapped()[..self.chunks.len() * 16]);
        for (slot, c) in self.chunks.iter().enumerate() {
            out[slot] = match c {
                Some(Chunk {
                    sector: Some(sector),
                    visible: true,
                    ..
                }) => {
                    let o = wts_stream::to_render_space(camera, *sector);
                    [o.x, o.y, o.z, 1.0]
                }
                _ => [0.0; 4],
            };
        }
    }

    // ---- frame --------------------------------------------------------------

    /// Records the frame: pending transfers, culling, shadows, the camera passes.
    fn record(&mut self, cascade_mask: u32) -> Result<()> {
        let cb = self.cb;
        unsafe {
            let d = &self.ctx.device;
            d.reset_command_buffer(cb, vk::CommandBufferResetFlags::empty())?;
            d.begin_command_buffer(
                cb,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;
            d.cmd_reset_query_pool(cb, self.queries, 0, STAMPS);
            d.cmd_write_timestamp2(cb, vk::PipelineStageFlags2::TOP_OF_PIPE, self.queries, 0);
            if let Some(t) = &self.pass_timer {
                t.begin(d, cb);
            }
        }
        if let Some(big) = self.flush_staging.take() {
            // Loading is over: frames copy through the small buffer.
            self.ctx.free_buffer(big);
        }
        self.compact_reserve(self.arenas[A_DRAW].ranges.cap().max(1))?;
        self.record_transfers(self.config.upload_bytes_per_frame.max(1 << 16));
        self.record_dynamic();
        self.record_movers();
        let d = &self.ctx.device;
        let (w, h) = (
            self.opts.width * self.opts.supersample,
            self.opts.height * self.opts.supersample,
        );
        let draw_cap = self.arenas[A_DRAW].ranges.cap().max(1);
        let draw_top = self.arenas[A_DRAW].ranges.high_water();
        let maxd = u64::from(draw_cap);
        let stride: u64 = if self.mesh { 16 } else { 24 };
        let (cmds, counts, index) = (self.cmds.buf, self.counts.buf, self.arenas[A_INDEX].buf.buf);
        let prepass = self.prepass;
        let timer = self.pass_timer.as_ref();
        let mark = |index: u32| {
            if let Some(t) = timer {
                t.mark(d, cb, index);
            }
        };
        let mut binds = BindCounts::default();
        let geometry = if self.mesh {
            vk::PipelineStageFlags2::TASK_SHADER_EXT | vk::PipelineStageFlags2::MESH_SHADER_EXT
        } else {
            vk::PipelineStageFlags2::VERTEX_SHADER | vk::PipelineStageFlags2::INDEX_INPUT
        };
        unsafe {
            d.cmd_fill_buffer(cb, counts, 0, mirrors::COUNTS_BYTES, 0);
            mark(1);
            // Uploads and clears are done before any shader reads the arrays.
            barrier(
                d,
                cb,
                (
                    vk::PipelineStageFlags2::COPY
                        | vk::PipelineStageFlags2::CLEAR
                        | vk::PipelineStageFlags2::DRAW_INDIRECT,
                    vk::AccessFlags2::TRANSFER_WRITE | vk::AccessFlags2::INDIRECT_COMMAND_READ,
                ),
                (
                    vk::PipelineStageFlags2::COMPUTE_SHADER
                        | geometry
                        | vk::PipelineStageFlags2::FRAGMENT_SHADER,
                    vk::AccessFlags2::SHADER_STORAGE_READ
                        | vk::AccessFlags2::SHADER_STORAGE_WRITE
                        | if self.mesh {
                            vk::AccessFlags2::NONE
                        } else {
                            vk::AccessFlags2::INDEX_READ
                        },
                ),
            );
            // Measuring: culling that also drops the draws in the hidden mask.
            self.record_cull(
                cb,
                draw_top,
                self.occl
                    .as_deref()
                    .filter(|o| o.mask_on)
                    .map(|o| (o.layout, o.set, o.cull_mask)),
            );
            mark(2);
            (binds.descriptor_sets, binds.pipelines, binds.dispatches) = (1, 4, 4);
            d.cmd_write_timestamp2(cb, vk::PipelineStageFlags2::COMPUTE_SHADER, self.queries, 1);
            barrier(
                d,
                cb,
                (
                    vk::PipelineStageFlags2::COMPUTE_SHADER,
                    vk::AccessFlags2::SHADER_STORAGE_WRITE,
                ),
                (
                    vk::PipelineStageFlags2::DRAW_INDIRECT
                        | vk::PipelineStageFlags2::COPY
                        | if self.mesh {
                            vk::PipelineStageFlags2::TASK_SHADER_EXT
                        } else {
                            vk::PipelineStageFlags2::VERTEX_SHADER
                        },
                    vk::AccessFlags2::INDIRECT_COMMAND_READ
                        | vk::AccessFlags2::SHADER_STORAGE_READ
                        | vk::AccessFlags2::TRANSFER_READ,
                ),
            );
            let none = (vk::PipelineStageFlags2::NONE, vk::AccessFlags2::NONE);
            image_barrier(
                d,
                cb,
                self.color.image,
                vk::ImageAspectFlags::COLOR,
                vk::ImageLayout::UNDEFINED,
                vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                // The last frame's picture may still be read by its readback copy or the presenter's blit.
                (
                    vk::PipelineStageFlags2::COPY | vk::PipelineStageFlags2::BLIT,
                    vk::AccessFlags2::NONE,
                ),
                (
                    vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
                    vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
                ),
            );
            image_barrier(
                d,
                cb,
                self.depth.image,
                vk::ImageAspectFlags::DEPTH,
                vk::ImageLayout::UNDEFINED,
                vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL,
                none,
                (
                    vk::PipelineStageFlags2::EARLY_FRAGMENT_TESTS
                        | vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS,
                    vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE
                        | vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_READ,
                ),
            );
            let clear_depth = vk::ClearValue {
                depth_stencil: vk::ClearDepthStencilValue {
                    depth: 0.0,
                    stencil: 0,
                },
            };
            // Screen-space occlusion first (ssao.rs): it needs nothing the shadows, mirrors or cube make, so their
            // rasterization can overlap its compute passes, and the camera pass waits for it (`finish`). The pre-pass writes depth and the shading normal for opaque and
            // cut-out draws, the compute passes turn them into the occlusion, and the camera pass below loads that depth.
            let ao_on = self.ssao.active();
            if let (true, Some((gimg, gview))) = (ao_on, self.ssao.gbuf()) {
                wts_trace::zone!("ssao prepass");
                image_barrier(
                    d,
                    cb,
                    gimg,
                    vk::ImageAspectFlags::COLOR,
                    vk::ImageLayout::UNDEFINED,
                    vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                    (
                        vk::PipelineStageFlags2::COMPUTE_SHADER,
                        vk::AccessFlags2::NONE,
                    ),
                    (
                        vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
                        vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
                    ),
                );
                let g_att = [vk::RenderingAttachmentInfo::default()
                    .image_view(gview)
                    .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                    .load_op(vk::AttachmentLoadOp::CLEAR)
                    .store_op(vk::AttachmentStoreOp::STORE)
                    .clear_value(vk::ClearValue {
                        color: vk::ClearColorValue { float32: [0.0; 4] },
                    })];
                let g_depth = vk::RenderingAttachmentInfo::default()
                    .image_view(self.depth.view)
                    .image_layout(vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL)
                    .load_op(vk::AttachmentLoadOp::CLEAR)
                    .store_op(vk::AttachmentStoreOp::STORE)
                    .clear_value(clear_depth);
                let g_area = vk::Rect2D {
                    offset: vk::Offset2D::default(),
                    extent: vk::Extent2D {
                        width: w,
                        height: h,
                    },
                };
                d.cmd_begin_rendering(
                    cb,
                    &vk::RenderingInfo::default()
                        .render_area(g_area)
                        .layer_count(1)
                        .color_attachments(&g_att)
                        .depth_attachment(&g_depth),
                );
                d.cmd_set_viewport(
                    cb,
                    0,
                    &[vk::Viewport {
                        x: 0.0,
                        y: 0.0,
                        width: w as f32,
                        height: h as f32,
                        min_depth: 0.0,
                        max_depth: 1.0,
                    }],
                );
                d.cmd_set_scissor(cb, 0, &[g_area]);
                d.cmd_bind_descriptor_sets(
                    cb,
                    vk::PipelineBindPoint::GRAPHICS,
                    self.pipes.layout,
                    0,
                    &[self.set],
                    &[],
                );
                d.cmd_bind_pipeline(cb, vk::PipelineBindPoint::GRAPHICS, self.pipes.ao_pre);
                for bucket in 0..2u32 {
                    d.cmd_push_constants(
                        cb,
                        self.pipes.layout,
                        vk::ShaderStageFlags::ALL,
                        0,
                        &bucket.to_le_bytes(),
                    );
                    let offset = u64::from(bucket) * maxd * stride;
                    if let Some(m) = &self.ctx.mesh {
                        m.cmd_draw_mesh_tasks_indirect_count(
                            cb,
                            cmds,
                            offset,
                            counts,
                            u64::from(bucket) * 4,
                            draw_cap,
                            stride as u32,
                        );
                    } else {
                        d.cmd_draw_indexed_indirect_count(
                            cb,
                            cmds,
                            offset,
                            counts,
                            u64::from(bucket) * 4,
                            draw_cap,
                            stride as u32,
                        );
                    }
                }
                binds.pipelines += 1;
                binds.push_constants += 2;
                binds.indirect_draws += 2;
                d.cmd_end_rendering(cb);
                image_barrier(
                    d,
                    cb,
                    gimg,
                    vk::ImageAspectFlags::COLOR,
                    vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    (
                        vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
                        vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
                    ),
                    (
                        vk::PipelineStageFlags2::COMPUTE_SHADER,
                        vk::AccessFlags2::SHADER_SAMPLED_READ,
                    ),
                );
                self.ssao.record(d, cb);
                if self.contact_shadows.active()
                    && shadows::sun_is_active(
                        self.daylight.as_ref().map_or([1.0; 3], |d| d.sun_color),
                    )
                {
                    self.contact_shadows.record(d, cb);
                }
            }
            // Sun shadows: the cascades share one 2x2 depth atlas. Only the
            // cascades in `cascade_mask` are redrawn; the others keep last frame's depth.
            let shadow_write = (
                vk::PipelineStageFlags2::EARLY_FRAGMENT_TESTS
                    | vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS,
                vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE
                    | vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_READ,
            );
            let old = if self.shadow_ready {
                vk::ImageLayout::DEPTH_READ_ONLY_OPTIMAL
            } else {
                vk::ImageLayout::UNDEFINED
            };
            image_barrier(
                d,
                cb,
                self.shadow.image,
                vk::ImageAspectFlags::DEPTH,
                old,
                vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL,
                none,
                shadow_write,
            );
            let shadow_att = vk::RenderingAttachmentInfo::default()
                .image_view(self.shadow.view)
                .image_layout(vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL)
                .load_op(if self.shadow_ready {
                    vk::AttachmentLoadOp::LOAD
                } else {
                    vk::AttachmentLoadOp::CLEAR
                })
                .store_op(vk::AttachmentStoreOp::STORE)
                .clear_value(clear_depth);
            let (atlas_w, atlas_h) = self.shadow_cfg.atlas_extent();
            let atlas = vk::Rect2D {
                offset: vk::Offset2D::default(),
                extent: vk::Extent2D {
                    width: atlas_w,
                    height: atlas_h,
                },
            };
            d.cmd_begin_rendering(
                cb,
                &vk::RenderingInfo::default()
                    .render_area(atlas)
                    .layer_count(1)
                    .depth_attachment(&shadow_att),
            );
            d.cmd_bind_descriptor_sets(
                cb,
                vk::PipelineBindPoint::GRAPHICS,
                self.pipes.layout,
                0,
                &[self.set],
                &[],
            );
            d.cmd_bind_pipeline(cb, vk::PipelineBindPoint::GRAPHICS, self.pipes.shadow);
            binds.descriptor_sets += 1;
            binds.pipelines += 1;
            if !self.mesh {
                d.cmd_bind_index_buffer(cb, index, 0, vk::IndexType::UINT32);
                binds.index_buffers += 1;
            }
            let casc_res = self.shadow_cfg.cascade_res;
            let far_res = self.shadow_cfg.far_res;
            for k in 0..CASCADES {
                if cascade_mask >> k & 1 == 0 {
                    continue;
                }
                // The last bucket draws the far view into the atlas's right half when FAR_BIT is set.
                let (x, y, side) = if k == CASCADES - 1 && cascade_mask & FAR_BIT != 0 {
                    (casc_res * 2, 0, far_res)
                } else {
                    ((k & 1) * casc_res, (k >> 1) * casc_res, casc_res)
                };
                let rect = vk::Rect2D {
                    offset: vk::Offset2D {
                        x: x as i32,
                        y: y as i32,
                    },
                    extent: vk::Extent2D {
                        width: side,
                        height: side,
                    },
                };
                d.cmd_set_viewport(
                    cb,
                    0,
                    &[vk::Viewport {
                        x: x as f32,
                        y: y as f32,
                        width: side as f32,
                        height: side as f32,
                        min_depth: 0.0,
                        max_depth: 1.0,
                    }],
                );
                d.cmd_set_scissor(cb, 0, &[rect]);
                if self.shadow_ready {
                    let att = [vk::ClearAttachment::default()
                        .aspect_mask(vk::ImageAspectFlags::DEPTH)
                        .clear_value(clear_depth)];
                    d.cmd_clear_attachments(
                        cb,
                        &att,
                        &[vk::ClearRect {
                            rect,
                            base_array_layer: 0,
                            layer_count: 1,
                        }],
                    );
                }
                let bucket = CAMERA_BUCKETS + k;
                binds.push_constants += 1;
                binds.indirect_draws += 1;
                d.cmd_push_constants(
                    cb,
                    self.pipes.layout,
                    vk::ShaderStageFlags::ALL,
                    0,
                    &bucket.to_le_bytes(),
                );
                let offset = u64::from(bucket) * maxd * stride;
                if let Some(m) = &self.ctx.mesh {
                    m.cmd_draw_mesh_tasks_indirect_count(
                        cb,
                        cmds,
                        offset,
                        counts,
                        u64::from(bucket) * 4,
                        draw_cap,
                        stride as u32,
                    );
                } else {
                    d.cmd_draw_indexed_indirect_count(
                        cb,
                        cmds,
                        offset,
                        counts,
                        u64::from(bucket) * 4,
                        draw_cap,
                        stride as u32,
                    );
                }
            }
            d.cmd_end_rendering(cb);
            image_barrier(
                d,
                cb,
                self.shadow.image,
                vk::ImageAspectFlags::DEPTH,
                vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL,
                vk::ImageLayout::DEPTH_READ_ONLY_OPTIMAL,
                shadow_write,
                (
                    vk::PipelineStageFlags2::FRAGMENT_SHADER,
                    vk::AccessFlags2::SHADER_SAMPLED_READ,
                ),
            );
            d.cmd_write_timestamp2(
                cb,
                vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS,
                self.queries,
                2,
            );
            mark(3);
            // Mirror views (mirrors.rs), before the camera passes that show them on the mirror glass.
            let mb = self.mirrors.record(&mirrors::Pass {
                d,
                mesh: self.ctx.mesh.as_ref(),
                cb,
                layout: self.pipes.layout,
                draw: self.pipes.draw,
                sky: self.pipes.sky,
                cmds,
                counts,
                draw_cap,
                stride,
            });
            binds.pipelines += mb.pipelines;
            binds.push_constants += mb.push_constants;
            binds.indirect_draws += mb.indirect_draws;
            binds.direct_draws += mb.direct_draws;
            // The vehicle cube's faces of this frame (cube.rs), after the mirrors, which read it as it was.
            let cb_binds = self.cube.record(&mirrors::Pass {
                d,
                mesh: self.ctx.mesh.as_ref(),
                cb,
                layout: self.pipes.layout,
                draw: [
                    self.pipes.cube_draw[0],
                    self.pipes.cube_draw[1],
                    self.pipes.cube_draw[2],
                    vk::Pipeline::null(),
                ],
                sky: self.pipes.cube_sky,
                cmds,
                counts,
                draw_cap,
                stride,
            });
            binds.pipelines += cb_binds.pipelines;
            binds.push_constants += cb_binds.push_constants;
            binds.indirect_draws += cb_binds.indirect_draws;
            binds.direct_draws += cb_binds.direct_draws;
            d.cmd_write_timestamp2(
                cb,
                vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
                self.queries,
                5,
            );
            // The AO result is read by the camera pass (ssao.rs).
            if ao_on {
                self.ssao.finish(d, cb);
                self.contact_shadows.finish(d, cb);
                // The camera pass loads this depth.
                barrier(
                    d,
                    cb,
                    (
                        vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS,
                        vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE,
                    ),
                    (
                        vk::PipelineStageFlags2::EARLY_FRAGMENT_TESTS
                            | vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS,
                        vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_READ
                            | vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE,
                    ),
                );
            }
            let color_att = [vk::RenderingAttachmentInfo::default()
                .image_view(self.color.view)
                .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .load_op(vk::AttachmentLoadOp::DONT_CARE)
                .store_op(vk::AttachmentStoreOp::STORE)];
            let depth_att = vk::RenderingAttachmentInfo::default()
                .image_view(self.depth.view)
                .image_layout(vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL)
                .load_op(if ao_on {
                    vk::AttachmentLoadOp::LOAD
                } else {
                    vk::AttachmentLoadOp::CLEAR
                })
                .store_op(if self.keep_depth {
                    vk::AttachmentStoreOp::STORE
                } else {
                    vk::AttachmentStoreOp::DONT_CARE
                })
                .clear_value(clear_depth);
            let area = vk::Rect2D {
                offset: vk::Offset2D::default(),
                extent: vk::Extent2D {
                    width: w,
                    height: h,
                },
            };
            d.cmd_begin_rendering(
                cb,
                &vk::RenderingInfo::default()
                    .render_area(area)
                    .layer_count(1)
                    .color_attachments(&color_att)
                    .depth_attachment(&depth_att),
            );
            d.cmd_set_viewport(
                cb,
                0,
                &[vk::Viewport {
                    x: 0.0,
                    y: 0.0,
                    width: w as f32,
                    height: h as f32,
                    min_depth: 0.0,
                    max_depth: 1.0,
                }],
            );
            d.cmd_set_scissor(cb, 0, &[area]);
            d.cmd_bind_descriptor_sets(
                cb,
                vk::PipelineBindPoint::GRAPHICS,
                self.pipes.layout,
                0,
                &[self.set],
                &[],
            );
            binds.descriptor_sets += 1;
            let draw_bucket = |bucket: u32| {
                d.cmd_push_constants(
                    cb,
                    self.pipes.layout,
                    vk::ShaderStageFlags::ALL,
                    0,
                    &bucket.to_le_bytes(),
                );
                let offset = u64::from(bucket) * maxd * stride;
                if let Some(m) = &self.ctx.mesh {
                    m.cmd_draw_mesh_tasks_indirect_count(
                        cb,
                        cmds,
                        offset,
                        counts,
                        u64::from(bucket) * 4,
                        draw_cap,
                        stride as u32,
                    );
                } else {
                    d.cmd_draw_indexed_indirect_count(
                        cb,
                        cmds,
                        offset,
                        counts,
                        u64::from(bucket) * 4,
                        draw_cap,
                        stride as u32,
                    );
                }
            };
            for bucket in 0..CAMERA_BUCKETS {
                if bucket == 2 {
                    // The sky goes after everything that writes depth, so it
                    // shades only the pixels left at the far plane.
                    d.cmd_bind_pipeline(cb, vk::PipelineBindPoint::GRAPHICS, self.pipes.sky);
                    d.cmd_draw(cb, 3, 1, 0, 0);
                    d.cmd_write_timestamp2(
                        cb,
                        vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
                        self.queries,
                        3,
                    );
                    mark(6);
                    binds.pipelines += 1;
                    binds.direct_draws += 1;
                }
                if bucket == 1 && prepass {
                    // Cut-outs overlap a lot (leaves): lay their depth down first with a
                    // cheap shader, then shade each pixel once with an "equal" depth test.
                    // The SSAO pre-pass has laid it down already, with the same discard rule.
                    if !ao_on {
                        d.cmd_bind_pipeline(
                            cb,
                            vk::PipelineBindPoint::GRAPHICS,
                            self.pipes.prepass,
                        );
                        draw_bucket(1);
                        binds.pipelines += 1;
                        binds.push_constants += 1;
                        binds.indirect_draws += 1;
                    }
                    d.cmd_bind_pipeline(cb, vk::PipelineBindPoint::GRAPHICS, self.pipes.draw[3]);
                } else {
                    d.cmd_bind_pipeline(
                        cb,
                        vk::PipelineBindPoint::GRAPHICS,
                        self.pipes.draw[bucket as usize],
                    );
                }
                draw_bucket(bucket);
                binds.pipelines += 1;
                binds.push_constants += 1;
                binds.indirect_draws += 1;
                if bucket < 2 {
                    mark(4 + bucket);
                }
            }
            if self.rain_streaks.count() > 0 && self.weather.rain_tex != NO_TEXTURE {
                // Rain streaks before additive flares, depth tested against the scene.
                d.cmd_bind_pipeline(cb, vk::PipelineBindPoint::GRAPHICS, self.pipes.rain);
                d.cmd_draw(cb, 3, self.rain_streaks.count(), 0, 0); // one triangle per live particle (P2, P5)
                binds.pipelines += 1;
                binds.direct_draws += 1;
            }
            if self.glass_drop_n > 0 {
                // Windshield raindrops: depth tested against wipers and A-pillars, zero depth write.
                d.cmd_bind_pipeline(cb, vk::PipelineBindPoint::GRAPHICS, self.pipes.glass_drops);
                d.cmd_draw(cb, 6, self.glass_drop_n, 0, 0);
                binds.pipelines += 1;
                binds.direct_draws += 1;
            }
            if !self.flares.is_empty() {
                // Lamp flares last: they add to whatever is behind them.
                d.cmd_bind_pipeline(cb, vk::PipelineBindPoint::GRAPHICS, self.pipes.flare);
                d.cmd_draw(cb, 6, self.flares.len() as u32, 0, 0);
                binds.pipelines += 1;
                binds.direct_draws += 1;
            }
            d.cmd_end_rendering(cb);
            d.cmd_write_timestamp2(
                cb,
                vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
                self.queries,
                4,
            );
            mark(7);
            image_barrier(
                d,
                cb,
                self.color.image,
                vk::ImageAspectFlags::COLOR,
                vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                (
                    vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
                    vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
                ),
                // Read next by a copy (picture readback) or by the presenter's blit.
                (
                    vk::PipelineStageFlags2::COPY | vk::PipelineStageFlags2::BLIT,
                    vk::AccessFlags2::TRANSFER_READ,
                ),
            );
            // The light meter's grid of this frame (meter.rs).
            d.cmd_copy_image_to_buffer(
                cb,
                self.color.image,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                self.meter.buf.buf,
                &self.meter.regions,
            );
            // Draw and triangle counts of this frame, for `frame_stats`.
            d.cmd_copy_buffer(
                cb,
                counts,
                self.stats_buf.buf,
                &[vk::BufferCopy::default().size(mirrors::COUNTS_BYTES)],
            );
            d.end_command_buffer(cb)?;
        }
        self.shadow_ready = true;
        self.mirrors.ready |= self.mirrors.drawn & ((1 << self.mirrors.n) - 1) != 0;
        if let Some(t) = &mut self.pass_timer {
            t.binds = binds;
        }
        Ok(())
    }

    fn frame_data(&self, cam: &Camera, cascade_mask: u32) -> Frame {
        let (w, h) = (self.opts.width as f32, self.opts.height as f32);
        // glam 0.34 camera module: right-handed Y-up view; the Vulkan projection
        // is reverse-Z (near -> 1, infinity -> 0) and already flips Y down.
        let view = cam.view();
        let proj = glam::camera::rh::proj::vulkan::perspective_infinite_reverse(
            cam.fov_y.to_radians(),
            w / h,
            cam.near,
        );
        let vp = proj * view;
        let (r0, r1, r2, r3) = (vp.row(0), vp.row(1), vp.row(2), vp.row(3));
        let plane = |p: Vec4| (p / p.truncate().length()).to_array();
        let planes = [
            plane(r3 + r0),
            plane(r3 - r0),
            plane(r3 + r1),
            plane(r3 - r1),
            plane(r3 - r2),
        ];
        let (hx, lx) = split(cam.position[0]);
        let (hy, ly) = split(cam.position[1]);
        let (hz, lz) = split(cam.position[2]);
        let sun = self.sun;
        let (shadow_vp, shadow_info) = self.cascade_matrices(cam);
        let ss = self.opts.supersample as f32;
        let proj_scale =
            self.opts.height as f32 * ss / (2.0 * (cam.fov_y.to_radians() * 0.5).tan());
        let day = self.daylight.unwrap_or_else(|| fixed_day(sun));
        let spots = self.spots;
        // The lamp stand-ins in the units of the frame's real exposure (daylight::night_unit): exactly 1 by day.
        let nu = if day.grade.bounds[1] > day.grade.bounds[0] { daylight::night_unit(1.0 - day.grade.weight, self.exposure_used) } else { 1.0 };
        // Map lights burn only while lamps are on, so a day frame carries none.
        let vn = self.vehicle_light_n as usize;
        let lamp_n = (vn
            + if day.night > 0.0 {
                self.map_light_n as usize
            } else {
                0
            })
        .min(gpu_types::MAX_LAMPS);
        let (vl, mls) = (&self.vehicle_lights, &*self.map_lights);
        let ml = |i: usize| if i < vn { &vl[i] } else { &mls[i - vn] };
        // Map lights carry the stock record's units (spec render-frame.md L2a), so only the vehicle lamps (fitted) are scaled.
        let nu_of = |i: usize| if i < vn { nu } else { 1.0 };
        let v = &self.view;
        // Flares: a quad whose texture is not on the GPU yet adds nothing.
        let ready = |slot: u32| -> u32 {
            if slot != NO_TEXTURE
                && self
                    .tex
                    .get(slot as usize)
                    .and_then(|t| t.as_ref())
                    .is_some_and(|t| t.seq <= self.done_seq)
            {
                slot
            } else {
                NO_TEXTURE
            }
        };
        let fl = &self.flares;
        let flare = |i: usize| fl.get(i).filter(|f| ready(f.texture) != NO_TEXTURE);
        let sky = &self.sky;
        Frame {
            sky_tex: [
                ready(sky.tex_a),
                ready(sky.tex_b),
                ready(sky.stars_tex),
                sky.blend.to_bits(),
            ],
            sky_tex2: [ready(sky.mask_a), ready(sky.mask_b), ready(sky.bad_a), ready(sky.bad_b)],
            sky_tex3: [ready(sky.bad_mask_a), ready(sky.bad_mask_b), sky.sky_w.to_bits(), sky.night_weight.to_bits()],
            sky_col: [
                sky.sky_color[0],
                sky.sky_color[1],
                sky.sky_color[2],
                sky.sun_opacity,
            ],
            sky_bot: [
                sky.sky_bottom[0],
                sky.sky_bottom[1],
                sky.sky_bottom[2],
                sky.stars_color,
            ],
            sun_halo: [
                sky.sun_halo[0],
                sky.sun_halo[1],
                sky.sun_halo[2],
                sky.moon_halo_scale,
            ],
            moon_dir: [
                sky.moon_dir.x,
                sky.moon_dir.y,
                sky.moon_dir.z,
                0.0,
            ],
            moon_col: [sky.moon_color[0], sky.moon_color[1], sky.moon_color[2], 0.0],
            moon_halo: [sky.moon_halo[0], sky.moon_halo[1], sky.moon_halo[2], 0.0],
            starmap_col: [
                sky.starmap_color[0],
                sky.starmap_color[1],
                sky.starmap_color[2],
                0.0,
            ],
            flare_n: [fl.len() as u32, 0, 0, 0],
            flare_pos: std::array::from_fn(|i| {
                flare(i).map_or([0.0; 4], |f| {
                    [
                        (f.position[0] - cam.position[0]) as f32,
                        (f.position[1] - cam.position[1]) as f32,
                        (f.position[2] - cam.position[2]) as f32,
                        f.texture as f32,
                    ]
                })
            }),
            flare_rect: std::array::from_fn(|i| flare(i).map_or([0.0; 4], |f| f.rect)),
            flare_uv: std::array::from_fn(|i| flare(i).map_or([0.0; 4], |f| f.uv)),
            flare_col: std::array::from_fn(|i| {
                flare(i).map_or([0.0; 4], |f| [f.color[0], f.color[1], f.color[2], f.pull])
            }),
            weather: [
                self.weather.wetness,
                self.weather.rain_intensity,
                self.weather.specular_strength,
                self.weather.env_strength,
            ],
            weather2: [
                self.weather.time_s,
                self.weather.shadow_strength,
                f32::from_bits(
                    if self
                        .tex
                        .get(self.weather.rain_tex as usize)
                        .and_then(|t| t.as_ref())
                        .is_some_and(|t| t.seq <= self.done_seq)
                    {
                        self.weather.rain_tex
                    } else {
                        NO_TEXTURE
                    },
                ),
                self.weather.rain_alpha,
            ],
            view_proj: vp.to_cols_array_2d(),
            inv_view_proj: vp.inverse().to_cols_array_2d(),
            cam_hi: [hx, hy, hz, self.rain_streaks.fall()],
            cam_lo: [lx, ly, lz, 0.0],
            planes,
            sun: [sun.x, sun.y, sun.z, day.night],
            fog: [day.fog[0], day.fog[1], day.fog[2], day.fog_curve[0]],
            horizon: [
                day.fog_sun[0],
                day.fog_sun[1],
                day.fog_sun[2],
                day.fog_curve[1],
            ],
            zenith: [day.fog_curve[2], day.fog_curve[3], day.sky_fog_density, 0.0],
            params: [
                proj_scale,
                self.opts.lod_pixels * ss,
                f32::from_bits(self.arenas[A_DRAW].ranges.high_water()),
                f32::from_bits(self.arenas[A_DRAW].ranges.cap().max(1)),
            ],
            flags: [
                u32::from(self.mesh),
                debug_view() | (ab() & 1) << 16,
                if self.cascade_count() > 0 {
                    CASCADES
                } else {
                    0
                },
                cascade_mask,
            ],
            shadow_vp,
            shadow_info,
            sun_color: [
                day.sun_color[0],
                day.sun_color[1],
                day.sun_color[2],
                self.exposure_used,
            ],
            sky_amb: [
                day.ambient[0],
                day.ambient[1],
                day.ambient[2],
                saturation_override().unwrap_or(1.0).max(0.0)
                    * if saturation_from_file() {
                        self.grade().saturation
                    } else {
                        1.0
                    },
            ],
            lamps: self.lamps,
            signals: self.signals,
            dash: self.dash,
            view: [
                v.object_m,
                v.vegetation_m,
                v.min_pixels * ss,
                v.veg_lod_scale,
            ],
            veg: [
                v.tree_shadow_m,
                v.plant_shadow_m,
                v.plant_radius_m,
                v.veg_soft_shadow_m,
            ],
            band: MeasureBand::uniform(self.band),
            sun_disc: [day.sun_dir.x, day.sun_dir.y, day.sun_dir.z, day.stars],
            disc_color: [day.disc[0], day.disc[1], day.disc[2], 0.0],
            sun_spec: [
                day.sun_specular[0],
                day.sun_specular[1],
                day.sun_specular[2],
                0.0,
            ],
            sky_top: [day.sky_top[0], day.sky_top[1], day.sky_top[2], 0.0],
            spot_pos: spots.map(|s| {
                [
                    (s.position[0] - cam.position[0]) as f32,
                    (s.position[1] - cam.position[1]) as f32,
                    (s.position[2] - cam.position[2]) as f32,
                    s.range,
                ]
            }),
            spot_dir: spots.map(|s| [s.forward.x, s.forward.y, s.forward.z, s.tan_h]),
            spot_right: spots.map(|s| [s.right.x, s.right.y, s.right.z, s.tan_v]),
            spot_col: spots.map(|s| [s.color[0] * nu, s.color[1] * nu, s.color[2] * nu, s.specular]),
            lamp_fill: [day.lamp_fill[0] * nu, day.lamp_fill[1] * nu, day.lamp_fill[2] * nu, 0.0],
            lamp_n: [lamp_n as u32, 0, 0, 0],
            lamp_pos: std::array::from_fn(|i| { let l = ml(i); [(l.position[0] - cam.position[0]) as f32, (l.position[1] - cam.position[1]) as f32, (l.position[2] - cam.position[2]) as f32, l.range] }),
            lamp_col: std::array::from_fn(|i| [ml(i).color[0] * nu_of(i), ml(i).color[1] * nu_of(i), ml(i).color[2] * nu_of(i), ml(i).cos_outer]),
            lamp_dir: std::array::from_fn(|i| [ml(i).dir.x, ml(i).dir.y, ml(i).dir.z, ml(i).cos_inner]),
            lamp_amb: std::array::from_fn(|i| [ml(i).ambient[0] * nu_of(i), ml(i).ambient[1] * nu_of(i), ml(i).ambient[2] * nu_of(i), ml(i).cut + if i < vn { 0.0 } else { 1024.0 * self.map_flags[i - vn] as f32 }]),
            // Filled by `mirror_frame` (mirrors.rs).
            mirror_n: [0; 4],
            mirror_view: [0.0; 4],
            mirror_vp: [[[0.0; 4]; 4]; MAX_MIRRORS],
            mirror_inv_vp: [[[0.0; 4]; 4]; MAX_MIRRORS],
            mirror_planes: [[0.0; 4]; 5 * MAX_MIRRORS],
            mirror_eye: [[0.0; 4]; MAX_MIRRORS],
            mirror_face: [[0.0; 4]; MAX_MIRRORS],
            mirror_uv: [[0.0; 4]; MAX_MIRRORS],
            mirror_rect: [[0.0; 4]; MAX_MIRRORS],
            // Filled by `cube_frame` (cube.rs).
            cube_vp: [[[0.0; 4]; 4]; 6],
            cube_inv_vp: [[[0.0; 4]; 4]; 6],
            cube_eye: [0.0; 4],
            cube_info: [u32::MAX, 0, 0, 0],
            ao_info: [0; 4],
            ao_cam: [[0.0; 4]; 3],
            ao_apply: ssao::AO_APPLY,
            tone: self.tone_curve().rows(),
            shadow_cfg: {
                let (aw, ah) = self.shadow_cfg.atlas_extent();
                [
                    self.shadow_cfg.sun_angular_radius,
                    1.0 / aw as f32,
                    1.0 / ah as f32,
                    self.shadow_cfg.cascade_res as f32,
                ]
            },
            shadow_ctrl: [
                self.shadow_cfg.mode as u32,
                self.frame_no as u32,
                u32::from(
                    self.ssao.active()
                        && self.contact_shadows.active()
                        && shadows::sun_is_active(day.sun_color),
                ),
                self.shadow_cfg.far_res,
            ],
            low_light: day.low_light,
            cloud_info: [ready(self.cloud_shadow.slot[0]), ready(self.cloud_shadow.slot[1]), self.cloud_shadow.axes.code(), 0],
            cloud_w: [self.cloud_shadow.weight[0], self.cloud_shadow.weight[1], 0.0, 0.0],
            cloud_uv: std::array::from_fn(|i| {
                let (a, o) = (self.cloud_shadow.area[i], self.cloud_shadow.offset[i]);
                let ax = self.cloud_shadow.axes;
                let b = cloud_shadow::camera_base(cam.position[0], cam.position[2], a, o, ax);
                let s = ax.sign() as f32;
                [if a[0] > 0.0 { s / a[0] } else { 0.0 }, if a[1] > 0.0 { s / a[1] } else { 0.0 }, b[0], b[1]]
            }),
        }
    }

    /// Sets the light of a time of day (`None`: back to the fixed 1:00 pm frame).
    pub fn set_daylight(&mut self, d: Option<daylight::Daylight>) {
        let sun = d.map_or_else(|| sun_dir(DAY_SUN.0, DAY_SUN.1), |d| d.light_dir);
        if self.casc_valid == 0 || shadows::sun_moved_enough(self.sun, sun) {
            self.sun = sun;
            self.casc_valid = 0;
        }
        self.daylight = d;
    }

    /// Exposure bounds, adaptation speeds and saturation for the fixed 1:00 pm frame (no clock).
    pub fn set_fixed_grade(&mut self, g: Option<daylight::Grade>) {
        self.fixed_grade = g;
    }

    /// Sun elevation in radians of the running day light; `None` for the fixed 1:00 pm frame.
    pub fn sun_elevation(&self) -> Option<f32> {
        self.daylight.as_ref().map(|d| d.sun_dir.y.clamp(-1.0, 1.0).asin())
    }

    /// The centre-weight input `c` of the metering (G6, G12): `meter::centre_c`, set each frame by `meter_hook.rs`.
    pub fn set_meter_centre_c(&mut self, c: f32) {
        self.meter.centre_c = c;
    }

    /// Stills: the exposure jumps to each frame's level instead of following it over time.
    pub fn set_meter_snap(&mut self, on: bool) {
        self.meter.snap = on;
    }

    /// The scene-linear level the meter read in the last frame, and the exposure that frame used.
    pub fn metered(&self) -> (f32, f32) {
        (self.meter.seen(), self.exposure_used)
    }

    /// Stock metering (meter.rs `spec`): target scale and the exposure it would give.
    pub fn metered_spec(&self) -> (f32, Option<f32>) {
        self.meter.spec()
    }

    fn grade(&self) -> daylight::Grade {
        match &self.daylight {
            Some(d) => d.grade,
            None => self.fixed_grade.unwrap_or_default(),
        }
    }

    /// The tone curve of the coming frame: the hour's (`tone.rs`), or the day capture's without a clock.
    fn tone_curve(&self) -> tone::ToneCurve {
        self.daylight.map_or_else(tone::ToneCurve::day, |d| d.tone)
    }

    /// The exposure of the coming frame. By default the stock metering (meter.rs `spec`, spec render-frame.md
    /// 2.7): the adapted scale times the hour's `target_gray` (0.2645 at 1:00 pm, 0.18 at night).
    /// `WTS_METER=fit` keeps our earlier fit (the hour's own value moved towards the fitted meter inside the
    /// file's bounds), `WTS_METER=0` the hour's own value. Env `WTS_EXPOSURE` overrides all.
    fn exposure_now(&self) -> f32 {
        if let Some(e) = exposure_override() {
            return e;
        }
        if meter_spec() {
            // Stock adaptation rows (exposure.md X1-X4): the soft limits and weights of the mixed keyframe.
            if let (Some(s), Some(d)) = (self.adapt_stops, self.daylight) {
                if d.grade.scale[1] > 0.0 {
                    return applied_exposure(s, d.target_gray);
                }
            }
            if let Some(a) = self.meter.spec_adapted() {
                return a * self.daylight.map_or(meter::spec::SCALE, |d| d.target_gray);
            }
        }
        let base = self.daylight.map_or(EXPOSURE, |d| d.exposure);
        let g = self.grade();
        match self.meter.exposure(g.bounds[0], g.bounds[1]) {
            Some(m) if g.weight > 0.0 && g.bounds[1] > g.bounds[0] && meter_on() => {
                (base.ln() + (m.ln() - base.ln()) * g.weight).exp()
            }
            _ => base,
        }
    }

    /// Exposure.md section 3 steps 5-8 with the uploaded rows (X1-X4, X7): the metered target `S` (stops) gets
    /// the soft limits `lo`, `hi`, `k` (row 0), then blends with last frame's applied stops by `wd` when
    /// `S > S0` and `wb` otherwise (row 1, `dt` = frame time). The first frame, and stills (`snap`), take `S`.
    /// Open: the target still comes from the CPU grid meter, which clamps it to its measured -11..3 stops
    /// (meter.rs `spec`, not a stock rule); the first-frame time step is the wall clock (cap 0.25 s).
    fn adapt_exposure(&mut self) {
        let dt = self.adapt_last.elapsed().as_secs_f32().min(0.25);
        self.adapt_last = Instant::now();
        let Some(d) = self.daylight else { return };
        let g = d.grade;
        if g.scale[1] <= 0.0 || !meter_spec() {
            return;
        }
        let kf = meter::adapt::Keyframe {
            min_scale: g.scale[0],
            max_scale: g.scale[1],
            scale_override: g.scale[2],
            dark_speed: g.adapt[1],
            bright_speed: g.adapt[0],
            target_gray: d.target_gray,
            contrast: 0.0,
            shoulder: 0.0,
        };
        let [[lo, hi, k, _], [wd, wb, _, _]] = meter::adapt::upload(Some(&kf), dt);
        let mut s = self.meter.spec().0.max(1e-30).log2();
        if s < lo {
            s = lo + (s - lo) * k;
        }
        if s > hi {
            s = hi + (s - hi) * k;
        }
        let prev = if self.meter.snap { None } else { self.adapt_stops };
        self.adapt_stops = Some(meter::adapt::blend(s, prev, wd, wb));
    }

    /// Sets weather parameters (clear weather by default).
    pub fn set_weather(&mut self, w: weather::WeatherState) {
        self.weather = w;
        // Sky batch 4 (sky-weather-complete P2, P4): live count and accumulated fall.
        self.rain_streaks.accept(w.rain_intensity);
        self.rain_streaks.step_clock(w.time_s);
    }

    /// Uploads windshield raindrops for the coming frame (zero allocation; empty hides them).
    pub fn set_glass_drops(&mut self, tex_slot: u32, drops: &[glass_drops::GlassDrop]) {
        let ready = self
            .tex
            .get(tex_slot as usize)
            .and_then(|t| t.as_ref())
            .is_some_and(|t| t.seq <= self.done_seq);
        if !ready || drops.is_empty() {
            self.glass_drop_n = 0;
            return;
        }
        let n = drops.len().min(glass_drops::MAX_GLASS_DROPS);
        let dst = self.glass_drop_buf.mapped();
        let elem = std::mem::size_of::<glass_drops::GlassDrop>();
        for (i, drop) in drops[..n].iter().enumerate() {
            let mut d = *drop;
            d.meta[1] = tex_slot;
            dst[i * elem..(i + 1) * elem].copy_from_slice(bytemuck::bytes_of(&d));
        }
        self.glass_drop_n = n as u32;
    }

    /// Sets the headlights (at most two; a range of 0 is off).
    pub fn set_spot_lights(&mut self, lights: &[daylight::SpotLight]) {
        self.spots = Default::default();
        for (s, l) in self.spots.iter_mut().zip(lights) {
            *s = *l;
        }
    }

    /// Sets the flare quads for the coming frames: at most `MAX_FLARES`, the caller picks.
    pub fn set_flares(&mut self, flares: &[daylight::Flare]) {
        self.flares.clear();
        self.flares
            .extend_from_slice(&flares[..flares.len().min(gpu_types::MAX_FLARES)]);
    }

    /// Puts a flare texture on the GPU and returns its slot for [`daylight::Flare::texture`]
    /// (`NO_TEXTURE` when there is no slot left). It stays for the life of the renderer.
    pub fn flare_texture(
        &mut self,
        key: u64,
        tex: &Arc<wts_cook::texture::CookedTexture>,
    ) -> Result<u32> {
        self.tex_acquire(key, tex, None)
    }

    /// Uploads a skybox or star-map texture to the bindless array for [`Renderer::set_sky`].
    pub fn sky_texture(
        &mut self,
        key: u64,
        tex: &Arc<wts_cook::texture::CookedTexture>,
    ) -> Result<u32> {
        self.tex_acquire(key, tex, None)
    }

    /// Sets the cloud shadow layers of the coming frames (empty state: no shadow, factor 1).
    pub fn set_cloud_shadow(&mut self, s: cloud_shadow::State) {
        self.cloud_shadow = s;
    }

    /// Sets the game skybox, halo, moon, and stars state (`sky::SkyState::default()` falls back to procedural).
    pub fn set_sky(&mut self, sky: sky::SkyState) {
        self.sky = sky;
    }

    /// True once every queued skybox / stars texture upload has completed on the GPU.
    pub fn sky_ready(&self) -> bool {
        [self.sky.tex_a, self.sky.tex_b, self.sky.stars_tex]
            .into_iter()
            .filter(|&s| s != NO_TEXTURE)
            .all(|s| {
                self.tex
                    .get(s as usize)
                    .and_then(|t| t.as_ref())
                    .is_some_and(|t| t.seq <= self.done_seq)
            })
    }

    /// Sets the map lights (street lamps) for the coming frames: at most `MAX_LAMPS`, the
    /// caller picks the nearest. They light the picture only while lamps are on (night).
    pub fn set_map_lights(&mut self, lights: &[daylight::StockLamp]) {
        let n = lights.len().min(gpu_types::MAX_LAMPS);
        for (i, l) in lights[..n].iter().enumerate() {
            self.map_lights[i] = l.light;
            self.map_flags[i] = l.flags;
        }
        self.map_light_n = n as u32;
    }

    /// Sets the lights of vehicle lamps (tail, brake, marker) for the coming frames: at most
    /// `MAX_VEHICLE_LIGHTS`. They burn by day too. A negative `cut` marks the falloff as
    /// inverse-square: `color` is then the light one metre away.
    pub fn set_vehicle_lights(&mut self, lights: &[daylight::MapLight]) {
        let n = lights.len().min(gpu_types::MAX_VEHICLE_LIGHTS);
        self.vehicle_lights[..n].copy_from_slice(&lights[..n]);
        self.vehicle_light_n = n as u32;
    }

    /// Points the sun: azimuth in degrees clockwise from north, elevation in degrees up.
    pub fn set_sun(&mut self, azimuth: f32, elevation: f32) {
        self.sun = sun_dir(azimuth, elevation);
        self.casc_valid = 0;
    }

    /// Shadow cascades in use: the view step's, unless env `WTS_CASCADES` says otherwise.
    fn cascade_count(&self) -> u32 {
        cascade_override()
            .unwrap_or(self.view.cascades)
            .min(CASCADES)
    }

    /// The far shadow view is the view step's (high and ultra: it replaces the old 900 m fourth
    /// cascade). On medium it cost 0.4 to 1.5 ms of GPU on the Barstow drive (shared GPU, 2026-12-08),
    /// so medium and lower stop at the last cascade (200 m on medium).
    fn far_shadow_on(&self) -> bool {
        far_shadow_override().unwrap_or(self.view.far_shadow)
    }

    fn light_axes(&self) -> (DVec3, DVec3, DVec3) {
        let l = self.sun;
        let right = Vec3::Y.cross(l).normalize();
        let up = l.cross(right);
        (right.as_dvec3(), up.as_dvec3(), l.as_dvec3())
    }

    /// Picks the cascades to redraw this frame and fits their boxes; returns
    /// the mask. The two near cascades are redrawn every frame; the far ones
    /// take turns, one per frame, and are sampled from where they were drawn.
    ///
    /// A box is fitted to the bounding sphere of its slice of the view
    /// frustum. A sphere keeps the box the same size as the camera turns, and
    /// its centre moves in whole texels, so shadow edges do not crawl.
    fn plan_cascades(&mut self, cam: &Camera) -> u32 {
        if self.shadow_cfg.mode != ShadowMode::Stock
            && !shadows::sun_is_active(self.daylight.as_ref().map_or([1.0; 3], |d| d.sun_color))
        {
            return 0;
        }
        let stagger = self.stagger;
        let (right, up, l) = self.light_axes();
        let aspect = self.opts.width as f32 / self.opts.height as f32;
        let fwd = cam.forward();
        let pos = DVec3::from_array(cam.position);
        // The texel grid hangs on the camera's sector for chunks (so a picture does not
        // depend on how far out the sector is) and on the world origin for a whole scene.
        let anchor = if self.legacy.is_some() {
            DVec3::ZERO
        } else {
            WorldPos(pos).sector().origin()
        };
        let rel = pos - anchor;
        let half = (cam.fov_y.to_radians() * 0.5).tan();
        // Squared tangent of the angle from the view axis to a frustum corner.
        let t2 = half * half * (1.0 + aspect * aspect);
        let near_n = self.cascade_count() as usize;
        if near_n == 0 {
            return 0;
        }
        let splits = if self.close_splits {
            CASCADE_FAR_CLOSE
        } else {
            CASCADE_FAR
        };
        // A box fitted to the bounding sphere of the frustum slice near..far, its centre snapped to
        // whole texels in the sun plane.
        let fit = |near: f32, far: f32, res: u32, depth: f32| {
            let c = (0.5 * (near + far) * (1.0 + t2)).min(far);
            let r = ((far - c) * (far - c) + far * far * t2).sqrt().ceil();
            let texel = f64::from(2.0 * r / res as f32);
            let centre = rel + fwd * f64::from(c);
            Casc {
                anchor,
                sx: (centre.dot(right) / texel).round() * texel,
                sy: (centre.dot(up) / texel).round() * texel,
                sz: centre.dot(l),
                r,
                texel: texel as f32,
                depth,
            }
        };
        let was = self.casc_valid;
        let valid = |k: usize| was >> k & 1 != 0;
        let odd = self.frame_no % 2 == 1;
        // The last cascade's bucket is shared with the far view when all four cascades are in use:
        // on its turns it alternates between the two. Either way the far view is redrawn every fourth
        // frame: it holds static distant casters (spec 1.4: only views 0 to 3 draw dynamic ones).
        let last = CASCADES as usize - 1;
        let far_due = if !self.far_shadow_on() {
            false
        } else if near_n <= last {
            !valid(FAR_VIEW) || !stagger || self.frame_no % 4 == 1
        } else if !valid(last) {
            false
        } else if !valid(FAR_VIEW) {
            true
        } else if stagger {
            odd && (self.frame_no / 2) % 2 == 0
        } else {
            odd
        };
        let mut mask = 0;
        for k in 0..near_n {
            let due = if k == last {
                !far_due && (!stagger || odd || !valid(k))
            } else {
                k < 2 || !stagger || !valid(k) || (self.frame_no + k as u64) % 2 == 0
            };
            if !due {
                continue;
            }
            let near = if k == 0 { cam.near } else { splits[k - 1] };
            self.casc[k] = fit(near, splits[k], self.shadow_cfg.cascade_res, SHADOW_DEPTH);
            self.casc_valid |= 1 << k;
            mask |= 1 << k;
        }
        if far_due {
            self.casc[FAR_VIEW] = fit(
                FAR_RANGE[0],
                FAR_RANGE[1],
                self.shadow_cfg.far_res,
                FAR_DEPTH,
            );
            self.casc_valid |= 1 << FAR_VIEW;
            mask |= 1 << last | FAR_BIT;
        }
        mask
    }

    /// Uses the alternate split table, 0-2, 2-27, 27-100 and 100-200 m, for close camera views
    /// (render-frame spec 3.1). Which camera types take it is still open (re-questions Q-light).
    pub fn set_close_shadow_splits(&mut self, on: bool) {
        if self.close_splits != on {
            self.close_splits = on;
            self.casc_valid &= 1 << FAR_VIEW;
        }
    }

    /// Camera-relative shadow matrices for the cascades and the far view as they were last drawn
    /// (sampling), with the matrix each command bucket draws with this frame (`draw`: view index per
    /// bucket). Info: x 1 / radius, y texel metres; the far view's z is the cascade count and w is 1
    /// once it has been drawn.
    fn cascade_matrices(
        &self,
        cam: &Camera,
    ) -> (
        [[[f32; 4]; 4]; CASCADES as usize + 1],
        [[f32; 4]; CASCADES as usize + 1],
    ) {
        let l = self.sun;
        let right = Vec3::Y.cross(l).normalize();
        let up = l.cross(right);
        let (right64, up64, l64) = self.light_axes();
        let pos = DVec3::from_array(cam.position);
        let mut vps = [[[0.0f32; 4]; 4]; CASCADES as usize + 1];
        let mut info = [[0.0f32; 4]; CASCADES as usize + 1];
        let near_n = self.cascade_count() as usize;
        let views = (0..near_n).chain((near_n > 0 && self.far_shadow_on()).then_some(FAR_VIEW));
        for k in views {
            let c = &self.casc[k];
            if self.casc_valid >> k & 1 == 0 {
                continue;
            }
            let rel = pos - c.anchor;
            let r = c.r;
            let tx = ((rel.dot(right64) - c.sx) / f64::from(r)) as f32;
            let ty = ((rel.dot(up64) - c.sy) / f64::from(r)) as f32;
            let tz = 0.5 + ((rel.dot(l64) - c.sz) / f64::from(2.0 * c.depth)) as f32;
            let (xr, yr, zr) = (right / r, up / r, l / (2.0 * c.depth));
            vps[k] = [
                [xr.x, yr.x, zr.x, 0.0],
                [xr.y, yr.y, zr.y, 0.0],
                [xr.z, yr.z, zr.z, 0.0],
                [tx, ty, tz, 1.0],
            ];
            info[k] = [1.0 / r, c.texel, 2.0 * c.depth, 0.0];
        }
        info[FAR_VIEW][2] = near_n as f32;
        info[FAR_VIEW][3] = f32::from(u8::from(
            near_n > 0 && self.far_shadow_on() && self.casc_valid >> FAR_VIEW & 1 != 0,
        ));
        (vps, info)
    }

    /// Renders one frame and waits for it. Returns the GPU and render-thread times.
    pub fn render(&mut self, cam: &Camera) -> Result<GpuTimes> {
        self.render_submit(cam)?;
        self.render_finish()
    }

    /// The first half of [`Self::render`]: records the frame and hands it to the GPU without waiting for it.
    /// Until [`Self::render_finish`] the caller may only do work that leaves the renderer alone, or work the
    /// GPU runs after this frame on the same queue (presenting it): that CPU time then overlaps the GPU's.
    pub fn render_submit(&mut self, cam: &Camera) -> Result<()> {
        wts_trace::zone!("render frame");
        let _load = wts_trace::load::scope("render frame").values(self.frame_no, 0, 0);
        let t0 = Instant::now();
        self.cam_pos = DVec3::from_array(cam.position);
        self.upload_ms = 0.0;
        wts_trace::threads::section("render: texture swaps, chunk pump");
        self.apply_tex_swaps();
        self.pump_streaming(self.config.stream_ms_per_frame);
        if self.frame_no % 16 == 0 {
            self.stream_textures();
        }
        self.upload_ms += t0.elapsed().as_secs_f64() * 1e3;
        wts_trace::threads::section("render: plan cascades");
        let mask = self.plan_cascades(cam);
        self.plan_mirrors(cam);
        wts_trace::threads::section("render: record commands");
        let record_started = self.pass_timer.is_some().then(Instant::now);
        self.record(mask)?;
        if let (Some(t), Some(at)) = (&mut self.pass_timer, record_started) {
            t.record_ms = at.elapsed().as_secs_f64() * 1e3;
        }
        wts_trace::threads::section("render: visibility, offsets, frame data");
        self.update_visibility();
        self.write_chunk_offsets(cam);
        self.write_dynamic_offset(cam);
        self.write_movers_offset(cam);
        self.exposure_used = self.exposure_now();
        let mut frame = self.frame_data(cam, mask);
        self.mirror_frame(cam, &mut frame);
        self.cube_frame(cam, &mut frame);
        let aspect = self.opts.width as f32 / self.opts.height as f32;
        if let Some(axes) = self.ssao.prepare(cam, aspect) {
            frame.ao_info = [1, 0, 0, 0];
            frame.ao_cam = axes;
            if self.contact_shadows.active() {
                let vp = glam::Mat4::from_cols_array_2d(&frame.view_proj);
                self.contact_shadows.prepare(cam, vp, self.sun, aspect);
            }
        }
        self.frame_ubo.mapped()[..size_of::<Frame>()].copy_from_slice(bytemuck::bytes_of(&frame));
        wts_trace::threads::section("render: submit");
        self.submit()?;
        self.submit_cpu = t0.elapsed();
        Ok(())
    }

    /// The second half of [`Self::render`]: waits for the GPU and reads the frame's times and counts.
    pub fn render_finish(&mut self) -> Result<GpuTimes> {
        wts_trace::zone!("render finish");
        let before = self.submit_cpu;
        {
            wts_trace::zone!("gpu wait");
            self.wait_submitted()?;
        }
        wts_trace::threads::section("render: free, read queries and stats");
        let t1 = Instant::now();
        self.free_deferred();
        if self.frame_no % TRIM_FRAMES == 0 {
            self.trim_arenas()?;
        }
        let adapt = self.grade().adapt;
        let curve = self.tone_curve();
        self.meter.read(self.exposure_used, adapt, &curve);
        self.adapt_exposure();
        if let Some(path) = std::env::var_os("WTS_SSAO_DUMP") {
            let at = std::env::var("WTS_SSAO_DUMP_FRAME")
                .ok()
                .and_then(|v| v.parse::<u32>().ok());
            if at.is_none_or(|n| n == self.ssao.frames()) {
                self.ssao.dump(&mut self.ctx, &path.to_string_lossy())?;
            }
        }
        self.frame_no += 1;
        let mut stamps = [0u64; STAMPS as usize];
        unsafe {
            self.ctx.device.get_query_pool_results(
                self.queries,
                0,
                &mut stamps,
                vk::QueryResultFlags::TYPE_64 | vk::QueryResultFlags::WAIT,
            )?
        };
        let period = f64::from(self.ctx.props.limits.timestamp_period) / 1e6;
        let ms = |a: usize, b: usize| stamps[b].saturating_sub(stamps[a]) as f64 * period;
        let counts: [u32; 48] = bytemuck::pod_read_unaligned(&self.stats_buf.mapped()[..192]);
        self.tally_mirrors(&counts);
        for b in 0..7 {
            self.stats.draws[b] = counts[b];
            self.stats.triangles[b] = counts[7 + b];
        }
        self.stat_frames += 1;
        self.stat_camera_tris += self.stats.camera_triangles();
        self.stat_shadow_tris += self.stats.shadow_triangles();
        self.stat_camera_draws += self.stats.camera_draws();
        let cpu_ms = (before + t1.elapsed()).as_secs_f64() * 1e3;
        if let Some(timer) = &mut self.pass_timer {
            timer.read(&self.ctx.device)?;
        }
        let t = GpuTimes {
            cull_ms: ms(0, 1),
            shadow_ms: ms(1, 2),
            mirror_ms: ms(2, 5),
            opaque_ms: ms(5, 3),
            blend_ms: ms(3, 4),
            total_ms: ms(0, 4),
            cpu_ms,
            upload_ms: self.upload_ms,
        };
        wts_trace::gpu_time("gpu shadow", t.shadow_ms);
        wts_trace::gpu_time("gpu mirrors", t.mirror_ms);
        wts_trace::gpu_time("gpu cull", t.cull_ms);
        wts_trace::gpu_time("gpu opaque+cutout+sky", t.opaque_ms);
        wts_trace::gpu_time("gpu blend", t.blend_ms);
        wts_trace::gpu_time("gpu frame", t.total_ms);
        wts_trace::gpu_time("render thread (no gpu wait)", t.cpu_ms);
        Ok(t)
    }

    /// The last frame as RGBA8 (sRGB), at the output size.
    pub fn read_rgba(&mut self) -> Result<Vec<u8>> {
        wts_trace::zone!("readback");
        let ss = self.opts.supersample;
        let (w, h) = (self.opts.width * ss, self.opts.height * ss);
        let (img, buf) = (self.color.image, self.readback.buf);
        let d = self.ctx.device.clone();
        self.ctx.once(|cb| unsafe {
            d.cmd_copy_image_to_buffer(
                cb,
                img,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                buf,
                &[vk::BufferImageCopy::default()
                    .image_subresource(
                        vk::ImageSubresourceLayers::default()
                            .aspect_mask(vk::ImageAspectFlags::COLOR)
                            .layer_count(1),
                    )
                    .image_extent(vk::Extent3D {
                        width: w,
                        height: h,
                        depth: 1,
                    })],
            )
        })?;
        let src = self.readback.mapped();
        if ss == 1 {
            return Ok(src[..(w * h * 4) as usize].to_vec());
        }
        // Box filter in linear light.
        let to_lin: Vec<f32> = (0..256).map(|i| srgb_to_linear(i as f32 / 255.0)).collect();
        let (ow, oh) = (self.opts.width, self.opts.height);
        if ID_VIEW.load(std::sync::atomic::Ordering::Relaxed) {
            // Ids are not colours: the first sample of each pixel, unfiltered.
            return Ok((0..oh)
                .flat_map(|y| (0..ow).map(move |x| ((y * w + x) * ss * 4) as usize))
                .flat_map(|i| src[i..i + 4].iter().copied())
                .collect());
        }
        let mut out = vec![0u8; (ow * oh * 4) as usize];
        let n = (ss * ss) as f32;
        for y in 0..oh {
            for x in 0..ow {
                let mut acc = [0.0f32; 4];
                for sy in 0..ss {
                    for sx in 0..ss {
                        let i = (((y * ss + sy) * w + x * ss + sx) * 4) as usize;
                        for c in 0..3 {
                            acc[c] += to_lin[src[i + c] as usize];
                        }
                        acc[3] += f32::from(src[i + 3]);
                    }
                }
                let o = ((y * ow + x) * 4) as usize;
                for c in 0..3 {
                    out[o + c] = (linear_to_srgb(acc[c] / n) * 255.0 + 0.5) as u8;
                }
                out[o + 3] = (acc[3] / n + 0.5) as u8;
            }
        }
        Ok(out)
    }
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        // Env WTS_STATS: what the culling emitted, as a mean over the frames rendered.
        if std::env::var_os("WTS_STATS").is_some() && self.stat_frames > 0 {
            let n = self.stat_frames as f64;
            let info = self.scene_info();
            println!(
                "render stats: view step {} ({}) | frames {} | camera draws {:.0} triangles {:.0} | shadow triangles {:.0} | scene draws {} (vegetation {}) triangles {}",
                self.config.view.step(),
                self.config.view.name(),
                self.stat_frames,
                self.stat_camera_draws as f64 / n,
                self.stat_camera_tris as f64 / n,
                self.stat_shadow_tris as f64 / n,
                info.draws,
                info.vegetation_draws,
                info.triangles
            );
        }
        unsafe {
            let _ = self.ctx.device.device_wait_idle();
        }
        self.clear();
        self.queue.clear();
        self.garbage.clear();
        self.free_deferred();
        let d = self.ctx.device.clone();
        unsafe {
            d.destroy_descriptor_pool(self.pool, None);
            d.destroy_fence(self.fence, None);
            d.destroy_query_pool(self.queries, None);
            if let Some(t) = self.pass_timer.take() {
                t.destroy(&d);
            }
            d.destroy_sampler(self.sampler, None);
            d.destroy_sampler(self.shadow_sampler, None);
            d.destroy_sampler(self.shadow_raw_sampler, None);
            d.destroy_pipeline(self.pipes.shadow, None);
            d.destroy_pipeline(self.pipes.prepass, None);
            d.destroy_pipeline(self.pipes.ao_pre, None);
            for p in self
                .pipes
                .draw
                .into_iter()
                .chain(self.pipes.cube_draw)
                .chain([self.pipes.cube_sky])
            {
                d.destroy_pipeline(p, None);
            }
            d.destroy_pipeline(self.pipes.sky, None);
            d.destroy_pipeline(self.pipes.flare, None);
            d.destroy_pipeline(self.pipes.rain, None);
            d.destroy_pipeline(self.pipes.glass_drops, None);
            d.destroy_pipeline_layout(self.pipes.layout, None);
            d.destroy_descriptor_set_layout(self.pipes.set_layout, None);
        }
        if let Some(o) = self.occl.take() {
            o.destroy(&mut self.ctx);
        }
        self.compact.destroy(&mut self.ctx);
        self.free_mirror_sheet();
        self.free_vehicle_cube();
        let no_img = || Img {
            image: vk::Image::null(),
            view: vk::ImageView::null(),
            alloc: None,
            tag: 0,
        };
        let no_buf = || Buf {
            buf: vk::Buffer::null(),
            alloc: None,
            size: 0,
            tag: 0,
        };
        self.ssao.destroy(&mut self.ctx);
        self.contact_shadows.destroy(&mut self.ctx);
        for img in [&mut self.color, &mut self.depth, &mut self.shadow] {
            let i = std::mem::replace(img, no_img());
            self.ctx.free_image(i);
        }
        for a in 0..8 {
            let b = std::mem::replace(&mut self.arenas[a].buf, no_buf());
            if let Some(s) = self.arenas[a].sparse.take() {
                self.ctx.free_sparse(s);
                continue;
            }
            self.ctx.free_buffer(b);
        }
        if let Some(big) = self.flush_staging.take() {
            self.ctx.free_buffer(big);
        }
        for buf in [
            &mut self.readback,
            &mut self.meter.buf,
            &mut self.frame_ubo,
            &mut self.cmds,
            &mut self.counts,
            &mut self.stats_buf,
            &mut self.chunk_buf,
            &mut self.glass_drop_buf,
            &mut self.staging,
        ] {
            let b = std::mem::replace(buf, no_buf());
            self.ctx.free_buffer(b);
        }
    }
}

/// Measuring switches from env `WTS_AB`, read once (a sum), so one build times old against new:
/// 1 = night-light quads are sent to the blended pass by day too (as before 2026-12-06),
/// 16 = the fragment shader as it was before (discards in the opaque pass, no early depth).
/// To be removed once Barstow and the night frame are timed (docs/bench-gpu.md).
fn ab() -> u32 {
    static AB: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *AB.get_or_init(|| {
        std::env::var("WTS_AB")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    })
}

/// The ID view of `ots parity --ids` (debug view 17 of draw.frag and sky.frag): every pixel holds the
/// material index and effect kind of the surface there, and `read_rgba` takes one sample per pixel.
/// Off unless a tool turns it on; for stills only (one switch for the whole program).
pub fn set_id_view(on: bool) {
    ID_VIEW.store(on, std::sync::atomic::Ordering::Relaxed);
}

static ID_VIEW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Debug view from env `WTS_DEBUG`, read once (1 = UV, 2 = unlit texture, 3 = material id).
fn debug_view() -> u32 {
    if ID_VIEW.load(std::sync::atomic::Ordering::Relaxed) {
        return 17;
    }
    static VIEW: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *VIEW.get_or_init(|| {
        std::env::var("WTS_DEBUG")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    })
}

/// Scene-linear light levels of the stock game's clear day at 1 pm, from our behaviour spec
/// of that frame: sun radiance (diffuse and specular alike) and one flat ambient colour.
/// Fixed for now; the game's climate profiles (`def/climate/*`) are not read yet.
const SUN: [f32; 3] = [23.14, 19.54, 15.24];
const SKY_AMB: [f32; 4] = [3.733, 4.716, 6.053, 0.0];
/// Fog colour looking away from the sun and towards it (same spec).
const FOG: [f32; 3] = [1.233, 2.220, 4.723];
const FOG_SUN: [f32; 3] = [0.894, 1.788, 3.506];
/// Fog: clear distance (m), halvings per metre past it, height offset (m), halvings of the density per metre of height.
const FOG_CURVE: [f32; 4] = [121.6, 0.001499, 4.306, 0.008];
/// One adaptation step (exposure.md section 3 steps 5-6): the target `s` in stops gets the soft limits of
/// row 0 `(lo, hi, k, k)`, then blends with the previous applied stops `s0` (`None`: first frame, take `s`)
/// by row 1 `(wd, wb)`: `wd` when `s > s0` (the scene got darker), else `wb`.
fn adapt_step(s: f32, s0: Option<f32>, rows: &[[f32; 4]; 2]) -> f32 {
    let [lo, hi, k, _] = rows[0];
    let mut s = s;
    if s < lo {
        s = lo + (s - lo) * k;
    }
    if s > hi {
        s = hi + (s - hi) * k;
    }
    let s0 = s0.unwrap_or(s);
    let w = if s > s0 { rows[1][0] } else { rows[1][1] };
    s + w * (s0 - s)
}

/// Exposure for the day frame, fixed: the stock game adapts it to the picture and our spec
/// does not have the adapted value, so this one is fitted to the lit road, wall, plants and gravel at the Barstow
/// compare spot. Env `WTS_EXPOSURE` overrides it.
const EXPOSURE: f32 = 0.165;

fn exposure_override() -> Option<f32> {
    static E: std::sync::OnceLock<Option<f32>> = std::sync::OnceLock::new();
    *E.get_or_init(|| {
        std::env::var("WTS_EXPOSURE")
            .ok()
            .and_then(|v| v.parse().ok())
    })
}

/// Env `WTS_SATURATION` (testing): a number is used as it is; `file` takes the climate file's
/// `color_saturation` (1.09 at 1:00 pm). The file's value is not applied by default: with it
/// all twelve parity spots scored worse (mean 21.0 against 20.5), our picture being more
/// yellow than stock already (docs/parity-set.md, "Exposure pass").
/// `WTS_METER=0`: the hour's fixed exposure, as before the meter.
fn saturation_override() -> Option<f32> {
    static S: std::sync::OnceLock<Option<f32>> = std::sync::OnceLock::new();
    *S.get_or_init(|| {
        std::env::var("WTS_SATURATION")
            .ok()
            .and_then(|v| v.parse().ok())
    })
}

fn saturation_from_file() -> bool {
    static F: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *F.get_or_init(|| std::env::var("WTS_SATURATION").is_ok_and(|v| v.trim() == "file"))
}

/// The stock metering of the exposure spec (meter.rs `spec`), unless `WTS_METER` is `fit` (our earlier fit) or `0`.
fn meter_spec() -> bool {
    static M: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *M.get_or_init(|| std::env::var("WTS_METER").map_or(true, |v| !matches!(v.trim(), "fit" | "0")))
}

fn meter_on() -> bool {
    static M: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *M.get_or_init(|| std::env::var("WTS_METER").map_or(true, |v| v.trim() != "0"))
}

/// The fixed 1:00 pm frame as a [`daylight::Daylight`]: what is drawn when no clock is set.
fn fixed_day(sun: Vec3) -> daylight::Daylight {
    daylight::Daylight {
        light_dir: sun,
        sun_dir: sun,
        sun_color: SUN,
        sun_specular: SUN,
        ambient: [SKY_AMB[0], SKY_AMB[1], SKY_AMB[2]],
        fog: FOG,
        fog_sun: FOG_SUN,
        fog_curve: FOG_CURVE,
        sky_fog_density: FOG_CURVE[1],
        exposure: EXPOSURE,
        night: 0.0,
        disc: SUN,
        sky_top: [0.0; 3],
        stars: 0.0,
        lamp_fill: [0.0; 3],
        grade: daylight::Grade::default(),
        tone: crate::tone::ToneCurve::day(),
        target_gray: crate::meter::spec::SCALE,
        low_light: [[1.907349e-9, 10000.0, 0.0, 0.0], [1.0, 1.0, 1.0, 0.0]],
    }
}

/// Sun for the same frame: azimuth clockwise from north and elevation, degrees.
const DAY_SUN: (f32, f32) = (194.5, 78.5);

/// Unit vector towards the sun from a compass azimuth and an elevation, degrees.
fn sun_dir(azimuth: f32, elevation: f32) -> Vec3 {
    let (a, e) = (azimuth.to_radians(), elevation.to_radians());
    Vec3::new(a.sin() * e.cos(), e.sin(), -a.cos() * e.cos())
}

/// The cut-out depth pre-pass, unless env `WTS_PREPASS` says otherwise.
const DEFAULT_PREPASS: bool = false;

/// Env `WTS_CASCADES` (0 turns sun shadows off), read once. Overrides the view step.
/// Env `WTS_FAR_SHADOW=0/1` forces the far shadow view (spec 1.4 view 4) off or on.
fn far_shadow_override() -> Option<bool> {
    static ON: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("WTS_FAR_SHADOW")
            .ok()
            .map(|v| v.trim() != "0")
    })
}

fn cascade_override() -> Option<u32> {
    static N: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    *N.get_or_init(|| {
        std::env::var("WTS_CASCADES")
            .ok()
            .and_then(|v| v.parse().ok())
    })
}

#[cfg(test)]
mod camera_roll_tests {
    use super::*;
    fn cam(yaw: f64, pitch: f64, roll: f64) -> Camera {
        Camera {
            position: [0.0; 3],
            yaw,
            pitch,
            fov_y: 55.0,
            near: 0.1,
            roll,
        }
    }
    #[test]
    fn zero_roll_matches_the_world_up_view() {
        let c = cam(35.0, 12.0, 0.0);
        let old = glam::camera::rh::view::look_to_mat4(Vec3::ZERO, c.forward().as_vec3(), Vec3::Y);
        assert!(c.view().abs_diff_eq(old, 1e-6));
    }
    #[test]
    fn roll_tilts_up_about_the_view_direction() {
        let c = cam(0.0, 0.0, 30.0);
        let (up, f) = (c.up(), c.forward());
        assert!(up.dot(f).abs() < 1e-9 && (up.length() - 1.0).abs() < 1e-9);
        // yaw 0 faces -Z, right is +X: positive roll leans the top toward +X.
        assert!((up.x - 0.5).abs() < 1e-9 && (up.y - 30f64.to_radians().cos()).abs() < 1e-9);
        // A world point to the viewer's right-up lands lower in the picture as the view rolls clockwise.
        let p = c.view().transform_point3(Vec3::new(0.0, 1.0, -5.0));
        assert!(p.x < 0.0, "{p:?}");
    }
}

/// The applied exposure of the stock metering: the adapted scale (2^stops) times the keyframe's
/// `target_gray` (spec render-frame.md "RD3-S1d / G12-PIN exposure scale"). No clamp: stock's 23:00 scale is
/// about 2^8.8..10.8 (E 320-360), far above the 38 an old build pinned it to.
fn applied_exposure(stops: f32, target_gray: f32) -> f32 {
    stops.exp2() * target_gray
}

#[cfg(test)]
mod adapt_step_tests {
    use super::*;

    /// RD3-S1d / G12-PIN: E = adapted x target_gray, with no stray clamp at either end.
    #[test]
    fn exposure_is_adapted_times_target_gray_unclamped() {
        // 20:00 stock capture: adapted 30.17 x 0.199146 = 6.01; steady 2^7.027 x 0.199146 = 26.0.
        assert!((applied_exposure(30.17f32.log2(), 0.199146) - 6.01).abs() < 0.01);
        assert!((applied_exposure(7.027, 0.199146) - 26.0).abs() < 0.1);
        // 23:00: stock scale up to 2^10.8 x gray 0.18 is above 300; a 38 pin would fail here.
        let e = applied_exposure(10.8, 0.18);
        assert!(e > 300.0 && (e - 10.8f32.exp2() * 0.18).abs() < 1e-3, "{e}");
        assert!((applied_exposure(8.83, 0.18) - 8.83f32.exp2() * 0.18).abs() < 1e-3);
    }

    /// Noon, Nice entry 0 (exposure.md X4 worked row): min 0.372, max 0.657, k 0.36, speeds 0.376 / 0.902 at 1/60 s.
    fn noon() -> [[f32; 4]; 2] {
        let kf = meter::adapt::Keyframe {
            min_scale: 0.372,
            max_scale: 0.657,
            scale_override: 0.36,
            dark_speed: 0.376,
            bright_speed: 0.902,
            target_gray: 0.2645,
            contrast: 0.0,
            shoulder: 0.0,
        };
        meter::adapt::upload(Some(&kf), 1.0 / 60.0)
    }

    #[test]
    fn first_frame_takes_the_soft_limited_target() {
        let r = noon();
        // 2 stops above hi (-0.6060): hi + 2.606 * 0.36
        let got = adapt_step(2.0, None, &r);
        assert!((got - (r[0][1] + (2.0 - r[0][1]) * 0.36)).abs() < 1e-5);
        // inside the limits: unchanged
        assert!((adapt_step(-1.0, None, &r) + 1.0).abs() < 1e-6);
    }

    #[test]
    fn darker_scene_uses_wd_and_brighter_uses_wb() {
        let r = noon();
        // target above the previous stops (exposure rises): weight wd 0.99217
        let up = adapt_step(-1.0, Some(-1.2), &r);
        assert!((up - (-1.0 + 0.99217 * -0.2)).abs() < 2e-5, "{up}");
        // target below (exposure falls): weight wb 0.96203
        let down = adapt_step(-1.2, Some(-1.0), &r);
        assert!((down - (-1.2 + 0.96203 * 0.2)).abs() < 2e-5, "{down}");
    }

    #[test]
    fn zero_time_frame_does_not_move() {
        let kf = meter::adapt::Keyframe {
            min_scale: 0.372,
            max_scale: 0.657,
            scale_override: 0.36,
            dark_speed: 0.376,
            bright_speed: 0.902,
            target_gray: 0.2645,
            contrast: 0.0,
            shoulder: 0.0,
        };
        let r = meter::adapt::upload(Some(&kf), 0.0);
        assert_eq!(adapt_step(-1.0, Some(-1.2), &r), -1.2);
    }
}
