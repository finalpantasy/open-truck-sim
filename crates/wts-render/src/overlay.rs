//! 2D overlay: solid and textured quads and text, drawn over the finished frame.
//!
//! How a frame uses it:
//!
//! 1. [`Overlay::begin`] with the size of the window in pixels, then any
//!    number of [`Overlay::rect`], [`Overlay::image`] and [`Overlay::text`]
//!    calls. Positions are window pixels, x right and y down, origin at the
//!    top left. These only write into a fixed array: no allocation, no Vulkan.
//! 2. [`Presenter::present_with`](crate::present::Presenter::present_with)
//!    draws the quads onto the swapchain image after the frame has been copied
//!    to it, so the overlay is at the window's own resolution whatever size
//!    the scene was rendered at.
//! 3. For a picture, [`Overlay::draw_on_frame`] draws the same quads onto the
//!    renderer's colour image, and [`Renderer::read_rgba`] then returns the
//!    frame with the overlay on it. This works without a visible window.
//!
//! Limits, all fixed at start-up: [`MAX_ATLASES`] atlases, [`MAX_QUADS`]
//! quads and [`MAX_BATCHES`] draws per frame (more are dropped and counted in
//! [`Overlay::dropped`]). Everything is drawn in the order it was added: a
//! run of quads of one atlas is one indexed draw call, so a panel drawn
//! after a picture covers it.
//!
//! Pictures: [`Overlay::add_atlas`] takes RGBA pixels, [`Overlay::add_texture`]
//! a game texture in the format it is stored in (block-compressed included),
//! as colour or as a signed distance field ([`TexKind::Sdf`]: the game's UI
//! fonts and icons), which stays sharp at any size.
//!
//! Lines: [`Overlay::set_lines`] uploads a fixed set of segments once (the
//! road map: [`MapSeg`], in metres), and [`Overlay::lines`] draws a range of
//! them through a [`LineView`] (place, turn, zoom, clip rectangle) as one
//! instanced draw call with smoothed edges. Nothing is rebuilt per frame.
//!
//! Text comes from one font atlas built at start-up (and again when
//! [`Overlay::set_text_sizes`] is called, for a window that changed height):
//! printable ASCII at up to [`MAX_FACES`] pixel sizes, rasterized with
//! `fontdue`. Text is drawn at exactly those sizes, one texel per pixel, so
//! it is sharp. A changing number stays still when it is drawn right-aligned
//! in a field of [`Overlay::digit_width`] per digit. Solid quads use a white block in the same atlas,
//! which is why a dashboard of rectangles and text is a single draw call.
//!
//! The font is read from the system at run time ([`system_font`]), not
//! shipped: nothing to license in a public repository, and the program is
//! Windows-only for now (see `present.rs`).
//!
//! Colours are `[r, g, b, a]` bytes, sRGB with straight alpha.

use anyhow::{Context, Result, anyhow, bail};
use ash::vk;
use bytemuck::{Pod, Zeroable};
use gpu_allocator::MemoryLocation;

use crate::ctx::{Buf, Img};
use crate::{COLOR, Renderer, image_barrier};

mod mesh;
pub use mesh::{MAX_MESH_INDICES, MAX_MESH_VERTICES, MeshVertex};

/// Atlases an overlay can hold: the font atlas and the pictures.
pub const MAX_ATLASES: usize = 160;
/// Quads a frame can draw, all atlases together.
pub const MAX_QUADS: usize = 8192;
/// Draws a frame can hold: a run of quads of one atlas, or one [`Overlay::lines`] call.
/// No cut for the quads (see [`Overlay::clip`]).
const NO_CLIP: [f32; 4] = [0.0, 0.0, -1.0, -1.0];
pub const MAX_BATCHES: usize = 128;
/// Segments the second line set holds ([`Overlay::add_lines`]).
pub const MAX_ADDED_LINES: usize = 8192;

/// How the shader reads a texture added with [`Overlay::add_texture`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TexKind {
    /// Colour times the quad's colour.
    Color,
    /// A signed distance field in this channel (0 red .. 3 alpha): the quad's
    /// colour, with the field's 0.5 contour as the smoothed edge.
    Sdf(u8),
    /// A multi-channel distance field in red, green and blue: the median of
    /// the three is the distance (the game's UI fonts and one-shape icons).
    Msdf,
}

/// One segment of the line set ([`Overlay::set_lines`]): ends in metres
/// (x right, y down on screen before the view turns it), half its width in
/// metres at `a` and at `b` (it runs linearly between), and an sRGB colour.
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct MapSeg {
    pub a: [f32; 2],
    pub b: [f32; 2],
    pub half_width: f32,
    pub half_end: f32,
    pub color: [u8; 4],
}

/// How [`Overlay::lines`] places the line set on the window.
#[derive(Debug, Clone, Copy)]
pub struct LineView {
    /// Clip rectangle in window pixels: x, y, width, height.
    pub clip: [f32; 4],
    /// The window pixel where `center` lands.
    pub origin: [f32; 2],
    /// The point of the line set (metres) that lands on `origin`.
    pub center: [f32; 2],
    /// Turn applied around `center`, radians, clockwise on screen.
    pub turn: f32,
    /// Pixels per metre.
    pub zoom: f32,
    /// Multiplies every segment's width.
    pub width_scale: f32,
    /// No segment is drawn thinner than twice this, pixels.
    pub min_half_px: f32,
    /// Added to every half width, pixels (an outline pass uses it).
    pub grow_px: f32,
    /// Replaces the segments' own colours by `[r, g, b]` (sRGB bytes) to the
    /// degree of the fourth byte: 0 keeps them, 255 replaces them.
    pub over: [u8; 4],
    /// The tilted view: depth gained per ground pixel up the window. 0 is the flat
    /// view from straight above. With an eye pitched `p` down from level and a focal
    /// length of `f` pixels this is `cos(p) / f`, and the horizon lies
    /// `squeeze / tilt` pixels above `origin`.
    pub tilt: f32,
    /// How much the up axis is squeezed at `center`: `sin(p)` for the tilted
    /// view, 1 for the flat one.
    pub squeeze: f32,
    /// The tilted eye's far plane as a depth (1 is the depth at `center`): nothing deeper is
    /// drawn. `f32::INFINITY` for none.
    pub far: f32,
    /// How far each segment reaches past its ends, in half widths, so a bend has no notch.
    /// 0 when a segment must end where it ends (dashed roads), 0.6 otherwise.
    pub end_reach: f32,
}

/// A point nearer the tilted eye than this depth is not placed (1 is the depth at `center`).
const NEAR: f32 = 0.2;

impl LineView {
    /// A point of the line set (metres) on the ground: pixels from `origin` before the tilt, x right, y down.
    pub fn ground(&self, m: [f32; 2]) -> [f32; 2] {
        let (c, s) = (self.turn.cos(), self.turn.sin());
        let (dx, dy) = ((m[0] - self.center[0]) * self.zoom, (m[1] - self.center[1]) * self.zoom);
        [dx * c - dy * s, dx * s + dy * c]
    }

    /// Depth of a ground point: 1 at `center`, more farther up the window.
    pub fn depth(&self, g: [f32; 2]) -> f32 {
        1.0 - g[1] * self.tilt
    }

    /// The window pixel of a ground point; none for a point behind the tilted eye or past its far plane.
    pub fn window(&self, g: [f32; 2]) -> Option<[f32; 2]> {
        let w = self.depth(g);
        (w >= NEAR && w <= self.far).then(|| [self.origin[0] + g[0] / w, self.origin[1] + g[1] * self.squeeze / w])
    }

    /// The part of the ground segment `a`..`b` between the tilted eye's near and far planes, if any.
    pub fn in_front(&self, a: [f32; 2], b: [f32; 2]) -> Option<([f32; 2], [f32; 2])> {
        // A hair inside, so that the cut end is itself a point `window` places.
        let cut = |p: [f32; 2], q: [f32; 2], wp: f32, wq: f32, at: f32| {
            let t = ((at - wp) / (wq - wp)).min(1.0);
            [p[0] + (q[0] - p[0]) * t, p[1] + (q[1] - p[1]) * t]
        };
        let (wa, wb) = (self.depth(a), self.depth(b));
        let (a, b) = match (wa >= NEAR, wb >= NEAR) {
            (true, true) => (a, b),
            (false, false) => return None,
            (false, true) => (cut(a, b, wa, wb, NEAR + 1e-3), b),
            (true, false) => (a, cut(b, a, wb, wa, NEAR + 1e-3)),
        };
        let (wa, wb, far) = (self.depth(a), self.depth(b), self.far);
        match (wa <= far, wb <= far) {
            (true, true) => Some((a, b)),
            (false, false) => None,
            (false, true) => Some((cut(a, b, wa, wb, far - 1e-3 * far), b)),
            (true, false) => Some((a, cut(b, a, wb, wa, far - 1e-3 * far))),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct LinePush {
    scale: [f32; 2],
    origin: [f32; 2],
    center: [f32; 2],
    rot: [f32; 2],
    zoom: f32,
    width_scale: f32,
    min_half_px: f32,
    grow_px: f32,
    over: [f32; 4],
    tilt: [f32; 2],
    far: f32,
    end_reach: f32,
}

#[derive(Clone, Copy)]
enum Batch {
    Quads { atlas: u8, first: u32, count: u32, clip: [f32; 4] },
    Lines { first: u32, count: u32, clip: [f32; 4], push: LinePush, added: bool },
    /// An indexed triangle mesh (`Overlay::mesh`).
    Mesh { atlas: u8, first_index: u32, count: u32, base_vertex: i32, clip: [f32; 4] },
}
/// Text sizes the font atlas can hold.
pub const MAX_FACES: usize = 4;

const FIRST_CHAR: u8 = 32;
const GLYPHS: usize = 95;
const ATLAS_WIDTH: u32 = 1024;
/// Side of the white block solid quads sample, texels.
const WHITE: u32 = 4;

/// An atlas of an [`Overlay`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AtlasId(u8);

/// The font atlas: text and solid quads.
pub const FONT: AtlasId = AtlasId(0);

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Vertex {
    pos: [f32; 2],
    uv: [f32; 2],
    color: [u8; 4],
}

#[derive(Clone, Copy, Default)]
struct Glyph {
    /// Texel rectangle in the atlas, as 0..1 coordinates: u0, v0, u1, v1.
    uv: [f32; 4],
    /// Left edge from the pen and top edge from the top of the line, pixels.
    offset: [f32; 2],
    size: [f32; 2],
    advance: f32,
}

#[derive(Clone, Copy)]
struct Face {
    line: f32,
    digit: f32,
    glyphs: [Glyph; GLYPHS],
}

struct Atlas {
    /// None for a view of an image another part owns (the mirror sheet).
    img: Option<Img>,
    /// The view the shader samples (the font atlas has its own, with the swizzle).
    view: vk::ImageView,
    own_view: bool,
    /// 1.0 for a signed distance field (read from the view's alpha).
    sdf: f32,
    size: [u32; 2],
}

/// The bytes of a system font fit for a dashboard: Bahnschrift, then Segoe
/// UI, Consolas and Arial (Windows), then DejaVu Sans. An error when none is
/// there; pass any TrueType or OpenType font to [`Overlay::new`] instead.
pub fn system_font() -> Result<Vec<u8>> {
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    if let Some(root) = std::env::var_os("WINDIR").or_else(|| std::env::var_os("SystemRoot")) {
        dirs.push(std::path::PathBuf::from(root).join("Fonts"));
    }
    dirs.push("/usr/share/fonts/truetype/dejavu".into());
    for dir in &dirs {
        for name in ["bahnschrift.ttf", "segoeui.ttf", "consola.ttf", "arial.ttf", "DejaVuSans.ttf"] {
            if let Ok(bytes) = std::fs::read(dir.join(name)) {
                return Ok(bytes);
            }
        }
    }
    bail!("no system font found for the overlay (looked in {dirs:?})")
}

/// Text formatted into a fixed buffer on the stack, for [`Overlay::text`]
/// without allocating: `write!(buf, "{speed:.0}")`, then `buf.as_str()`.
/// What does not fit is cut off.
pub struct TextBuf<const N: usize> {
    bytes: [u8; N],
    len: usize,
}

impl<const N: usize> TextBuf<N> {
    pub fn new() -> Self {
        TextBuf { bytes: [0; N], len: 0 }
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    pub fn as_str(&self) -> &str {
        // Only whole characters are ever copied in.
        std::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
}

impl<const N: usize> Default for TextBuf<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> std::fmt::Write for TextBuf<N> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        for c in s.chars() {
            let n = c.len_utf8();
            if self.len + n > N {
                break;
            }
            c.encode_utf8(&mut self.bytes[self.len..self.len + n]);
            self.len += n;
        }
        Ok(())
    }
}

pub struct Overlay {
    font: fontdue::Font,
    faces: [Option<Face>; MAX_FACES],
    /// Centre of the white block in the font atlas.
    white_uv: [f32; 2],
    atlases: Vec<Atlas>,
    vertices: Box<[Vertex]>,
    quads: u32,
    batches: [Batch; MAX_BATCHES],
    batch_count: usize,
    /// The line set and its segment count.
    lines: Option<(Buf, u32)>,
    /// The second line set ([`Overlay::add_lines`]) and how many segments it holds.
    added: Buf,
    added_count: u32,
    line_layout: vk::PipelineLayout,
    line_modules: [vk::ShaderModule; 2],
    line_pipelines: Vec<(vk::Format, vk::Pipeline)>,
    size: [f32; 2],
    /// The rectangle the quads added from now on are cut to, window pixels; a negative width is no cut.
    clip: [f32; 4],
    /// Quads that did not fit since start-up.
    pub dropped: u64,
    /// `begin` calls, and the one whose vertices are in the GPU buffer.
    built: u64,
    uploaded: u64,
    vbuf: Buf,
    /// Triangle meshes of the frame (`Overlay::mesh`).
    mesh: mesh::Stage,
    ibuf: Buf,
    sampler: vk::Sampler,
    set_layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    sets: [vk::DescriptorSet; MAX_ATLASES],
    layout: vk::PipelineLayout,
    modules: [vk::ShaderModule; 2],
    /// One pipeline per target format (the frame's and the swapchain's).
    pipelines: Vec<(vk::Format, vk::Pipeline)>,
    queries: vk::QueryPool,
    stamped: bool,
    gpu_ms: f64,
}

impl Overlay {
    /// An overlay with text at the pixel sizes in `text_px` (at most
    /// [`MAX_FACES`]; a face is named by its index in this list). `font` is a
    /// TrueType or OpenType file, for example [`system_font`]'s.
    pub fn new(r: &mut Renderer, font: &[u8], text_px: &[f32]) -> Result<Self> {
        wts_trace::zone!("overlay init");
        let font = fontdue::Font::from_bytes(font, fontdue::FontSettings::default()).map_err(|e| anyhow!("overlay font: {e}"))?;
        let ctx = &mut r.ctx;
        let vertices = vec![Vertex::zeroed(); MAX_QUADS * 4].into_boxed_slice();
        let vbuf = ctx.buffer(size_of_val(&*vertices) as u64, vk::BufferUsageFlags::VERTEX_BUFFER, MemoryLocation::CpuToGpu, "overlay vertices")?;
        let added = ctx.buffer((MAX_ADDED_LINES * size_of::<MapSeg>()) as u64, vk::BufferUsageFlags::VERTEX_BUFFER, MemoryLocation::CpuToGpu, "overlay added lines")?;
        let mesh = mesh::Stage::new(ctx)?;
        let indices: Vec<u16> = (0..MAX_QUADS as u16).flat_map(|q| [0, 1, 2, 2, 1, 3].map(|i| q * 4 + i)).collect();
        let ibuf = ctx.upload(bytemuck::cast_slice(&indices), vk::BufferUsageFlags::INDEX_BUFFER, "overlay indices")?;
        let d = &ctx.device;
        let (sampler, set_layout, pool, sets, layout, modules, queries, line_layout, line_modules) = unsafe {
            let sampler = d.create_sampler(
                &vk::SamplerCreateInfo::default()
                    .mag_filter(vk::Filter::LINEAR)
                    .min_filter(vk::Filter::LINEAR)
                    .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE),
                None,
            )?;
            let bindings = [vk::DescriptorSetLayoutBinding::default().binding(0).descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER).descriptor_count(1).stage_flags(vk::ShaderStageFlags::FRAGMENT)];
            let set_layout = d.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings), None)?;
            let sizes = [vk::DescriptorPoolSize::default().ty(vk::DescriptorType::COMBINED_IMAGE_SAMPLER).descriptor_count(MAX_ATLASES as u32)];
            let pool = d.create_descriptor_pool(&vk::DescriptorPoolCreateInfo::default().max_sets(MAX_ATLASES as u32).pool_sizes(&sizes), None)?;
            let layouts = [set_layout; MAX_ATLASES];
            let allocated = d.allocate_descriptor_sets(&vk::DescriptorSetAllocateInfo::default().descriptor_pool(pool).set_layouts(&layouts))?;
            let mut sets = [vk::DescriptorSet::null(); MAX_ATLASES];
            sets.copy_from_slice(&allocated);
            let push = [vk::PushConstantRange::default().stage_flags(vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT).size(16)];
            let set_layouts = [set_layout];
            let layout = d.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&set_layouts).push_constant_ranges(&push), None)?;
            let module = |bytes: &[u8]| -> Result<vk::ShaderModule> {
                let code = ash::util::read_spv(&mut std::io::Cursor::new(bytes))?;
                Ok(d.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&code), None)?)
            };
            let modules = [module(include_bytes!(concat!(env!("OUT_DIR"), "/overlay.vert.spv")))?, module(include_bytes!(concat!(env!("OUT_DIR"), "/overlay.frag.spv")))?];
            let queries = d.create_query_pool(&vk::QueryPoolCreateInfo::default().query_type(vk::QueryType::TIMESTAMP).query_count(2), None)?;
            let line_push = [vk::PushConstantRange::default().stage_flags(vk::ShaderStageFlags::VERTEX).size(size_of::<LinePush>() as u32)];
            let line_layout = d.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().push_constant_ranges(&line_push), None)?;
            let line_modules = [module(include_bytes!(concat!(env!("OUT_DIR"), "/overlay_lines.vert.spv")))?, module(include_bytes!(concat!(env!("OUT_DIR"), "/overlay_lines.frag.spv")))?];
            (sampler, set_layout, pool, sets, layout, modules, queries, line_layout, line_modules)
        };
        let mut o = Overlay {
            font,
            faces: [None; MAX_FACES],
            white_uv: [0.0; 2],
            atlases: Vec::with_capacity(MAX_ATLASES),
            vertices,
            quads: 0,
            batches: [Batch::Quads { atlas: 0, first: 0, count: 0, clip: NO_CLIP }; MAX_BATCHES],
            batch_count: 0,
            lines: None,
            added,
            added_count: 0,
            line_layout,
            line_modules,
            line_pipelines: Vec::with_capacity(2),
            size: [1.0, 1.0],
            clip: NO_CLIP,
            dropped: 0,
            built: 0,
            uploaded: 0,
            vbuf,
            mesh,
            ibuf,
            sampler,
            set_layout,
            pool,
            sets,
            layout,
            modules,
            pipelines: Vec::with_capacity(2),
            queries,
            stamped: false,
            gpu_ms: 0.0,
        };
        let font_atlas = o.build_font(r, text_px)?;
        o.atlases.push(font_atlas);
        o.bind(r, 0);
        o.pipeline(&r.ctx.device, COLOR)?;
        Ok(o)
    }

    /// Makes the font atlas again for other text sizes (a window that changed
    /// height). Waits for the GPU and allocates: not for every frame.
    pub fn set_text_sizes(&mut self, r: &mut Renderer, text_px: &[f32]) -> Result<()> {
        wts_trace::zone!("overlay font atlas");
        let new = self.build_font(r, text_px)?;
        unsafe { r.ctx.device.device_wait_idle()? };
        let old = std::mem::replace(&mut self.atlases[0], new);
        Self::free_atlas(r, old);
        self.bind(r, 0);
        Ok(())
    }

    /// Adds a picture atlas: `rgba` is `width * height` sRGB pixels with
    /// straight alpha. Quads take parts of it with [`Overlay::image`].
    pub fn add_atlas(&mut self, r: &mut Renderer, rgba: &[u8], width: u32, height: u32) -> Result<AtlasId> {
        if self.atlases.len() == MAX_ATLASES {
            bail!("the overlay holds {MAX_ATLASES} atlases");
        }
        if rgba.len() != (width * height * 4) as usize {
            bail!("overlay atlas: {} bytes for {width}x{height}", rgba.len());
        }
        let img = Self::texture(r, rgba, width, height, vk::Format::R8G8B8A8_SRGB, "overlay atlas")?;
        let id = self.atlases.len();
        self.atlases.push(Atlas { view: img.view, img: Some(img), own_view: false, sdf: 0.0, size: [width, height] });
        self.bind(r, id);
        Ok(AtlasId(id as u8))
    }

    /// Adds a game texture as an atlas, in the format it is stored in (its
    /// top level only). Colour textures are read as sRGB whatever the file
    /// says, as the game's UI does.
    pub fn add_texture(&mut self, r: &mut Renderer, t: &wts_formats::texture::Texture, kind: TexKind) -> Result<AtlasId> {
        use wts_formats::texture::Format as F;
        if self.atlases.len() == MAX_ATLASES {
            bail!("the overlay holds {MAX_ATLASES} atlases");
        }
        let srgb = kind == TexKind::Color;
        let format = match (t.format, srgb) {
            (F::Bc1, true) => vk::Format::BC1_RGBA_SRGB_BLOCK,
            (F::Bc1, false) => vk::Format::BC1_RGBA_UNORM_BLOCK,
            (F::Bc2, true) => vk::Format::BC2_SRGB_BLOCK,
            (F::Bc2, false) => vk::Format::BC2_UNORM_BLOCK,
            (F::Bc3, true) => vk::Format::BC3_SRGB_BLOCK,
            (F::Bc3, false) => vk::Format::BC3_UNORM_BLOCK,
            (F::Bc4, _) => vk::Format::BC4_UNORM_BLOCK,
            (F::Bc5, _) => vk::Format::BC5_UNORM_BLOCK,
            (F::Bc7, true) => vk::Format::BC7_SRGB_BLOCK,
            (F::Bc7, false) => vk::Format::BC7_UNORM_BLOCK,
            (F::Rgba8, true) => vk::Format::R8G8B8A8_SRGB,
            (F::Rgba8, false) | (F::Rg16, _) => vk::Format::R8G8B8A8_UNORM,
            (F::Bgra8, true) => vk::Format::B8G8R8A8_SRGB,
            (F::Bgra8, false) => vk::Format::B8G8R8A8_UNORM,
            (F::Rgb9e5, _) => vk::Format::E5B9G9R9_UFLOAT_PACK32,
        };
        let top = t.mips.first().context("overlay texture without a level")?;
        let img = Self::texture(r, top, t.width, t.height, format, "overlay texture")?;
        let id = self.atlases.len();
        let atlas = match kind {
            TexKind::Color => Atlas { view: img.view, img: Some(img), own_view: false, sdf: 0.0, size: [t.width, t.height] },
            TexKind::Msdf => Atlas { view: img.view, img: Some(img), own_view: false, sdf: 2.0, size: [t.width, t.height] },
            TexKind::Sdf(channel) => {
                // The shader reads the field from alpha, whatever channel the file keeps it in.
                let from = [vk::ComponentSwizzle::R, vk::ComponentSwizzle::G, vk::ComponentSwizzle::B, vk::ComponentSwizzle::A][usize::from(channel.min(3))];
                let view = unsafe {
                    r.ctx.device.create_image_view(
                        &vk::ImageViewCreateInfo::default()
                            .image(img.image)
                            .view_type(vk::ImageViewType::TYPE_2D)
                            .format(format)
                            .components(vk::ComponentMapping { r: vk::ComponentSwizzle::ONE, g: vk::ComponentSwizzle::ONE, b: vk::ComponentSwizzle::ONE, a: from })
                            .subresource_range(vk::ImageSubresourceRange::default().aspect_mask(vk::ImageAspectFlags::COLOR).level_count(1).layer_count(1)),
                        None,
                    )?
                };
                Atlas { img: Some(img), view, own_view: true, sdf: 1.0, size: [t.width, t.height] }
            }
        };
        self.atlases.push(atlas);
        self.bind(r, id);
        Ok(AtlasId(id as u8))
    }

    /// Adds a view of an image the renderer owns (sampled, read-only layout between frames), such as the
    /// mirror sheet: the overlay draws it but never frees it. Add it again if the renderer remakes the image.
    pub fn add_view(&mut self, r: &Renderer, view: vk::ImageView, size: [u32; 2]) -> Result<AtlasId> {
        if self.atlases.len() == MAX_ATLASES {
            bail!("the overlay holds {MAX_ATLASES} atlases");
        }
        let id = self.atlases.len();
        self.atlases.push(Atlas { img: None, view, own_view: false, sdf: 0.0, size });
        self.bind(r, id);
        Ok(AtlasId(id as u8))
    }

    /// Width and height of an atlas in texels.
    pub fn atlas_size(&self, atlas: AtlasId) -> [u32; 2] {
        self.atlases.get(usize::from(atlas.0)).map_or([1, 1], |a| a.size)
    }

    /// Adds an indexed triangle mesh (a menu library's output) drawn with `atlas`, in order with the
    /// quads, cut to `clip` (window pixels: x, y, width, height; `None` for no cut). Vertex positions
    /// are window pixels. Copies into arrays made at start-up: no allocation, no Vulkan. A mesh that
    /// does not fit ([`MAX_MESH_VERTICES`], [`MAX_MESH_INDICES`], [`MAX_BATCHES`]) is dropped and counted in
    /// [`Overlay::dropped`].
    pub fn mesh(&mut self, atlas: AtlasId, clip: Option<[f32; 4]>, vertices: &[MeshVertex], indices: &[u32]) {
        if indices.is_empty() {
            return;
        }
        if usize::from(atlas.0) >= self.atlases.len() || self.batch_count == MAX_BATCHES {
            self.dropped += 1;
            return;
        }
        let Some((first_index, base_vertex)) = self.mesh.push(vertices, indices) else {
            self.dropped += 1;
            return;
        };
        self.batches[self.batch_count] = Batch::Mesh { atlas: atlas.0, first_index, count: indices.len() as u32, base_vertex, clip: clip.unwrap_or(self.clip) };
        self.batch_count += 1;
    }

    /// Replaces the pixels (and size) of a picture atlas added with [`Overlay::add_atlas`]. Waits for
    /// the GPU and allocates: for a font atlas that grew, not for every frame.
    pub fn replace_atlas(&mut self, r: &mut Renderer, atlas: AtlasId, rgba: &[u8], width: u32, height: u32) -> Result<()> {
        let id = usize::from(atlas.0);
        if id == 0 || id >= self.atlases.len() || rgba.len() != (width * height * 4) as usize {
            bail!("overlay replace_atlas: atlas {id} of {}, {} bytes for {width}x{height}", self.atlases.len(), rgba.len());
        }
        let img = Self::texture(r, rgba, width, height, vk::Format::R8G8B8A8_SRGB, "overlay atlas")?;
        unsafe { r.ctx.device.device_wait_idle()? };
        let old = std::mem::replace(&mut self.atlases[id], Atlas { view: img.view, img: Some(img), own_view: false, sdf: 0.0, size: [width, height] });
        Self::free_atlas(r, old);
        self.bind(r, id);
        Ok(())
    }

    /// Replaces the line set ([`Overlay::lines`] draws ranges of it). Waits
    /// for the GPU and allocates: for start-up, or once when a map is ready.
    pub fn set_lines(&mut self, r: &mut Renderer, segments: &[MapSeg]) -> Result<()> {
        wts_trace::zone!("overlay line set");
        unsafe { r.ctx.device.device_wait_idle()? };
        if let Some((old, _)) = self.lines.take() {
            r.ctx.free_buffer(old);
        }
        if !segments.is_empty() {
            let buf = r.ctx.upload(bytemuck::cast_slice(segments), vk::BufferUsageFlags::VERTEX_BUFFER, "overlay lines")?;
            self.lines = Some((buf, segments.len() as u32));
        }
        Ok(())
    }

    /// Segments in the line set.
    pub fn line_count(&self) -> u32 {
        self.lines.as_ref().map_or(0, |l| l.1)
    }

    fn bind(&self, r: &Renderer, atlas: usize) {
        let info = [vk::DescriptorImageInfo::default().sampler(self.sampler).image_view(self.atlases[atlas].view).image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
        let write = [vk::WriteDescriptorSet::default().dst_set(self.sets[atlas]).dst_binding(0).descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER).image_info(&info)];
        unsafe { r.ctx.device.update_descriptor_sets(&write, &[]) };
    }

    fn free_atlas(r: &mut Renderer, a: Atlas) {
        if a.own_view {
            unsafe { r.ctx.device.destroy_image_view(a.view, None) };
        }
        if let Some(img) = a.img {
            r.ctx.free_image(img);
        }
    }

    fn texture(r: &mut Renderer, pixels: &[u8], width: u32, height: u32, format: vk::Format, name: &str) -> Result<Img> {
        let ctx = &mut r.ctx;
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(format)
            .extent(vk::Extent3D { width, height, depth: 1 })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .usage(vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST);
        let img = ctx.image(&info, vk::ImageAspectFlags::COLOR, name)?;
        let mut staging = ctx.buffer(pixels.len() as u64, vk::BufferUsageFlags::TRANSFER_SRC, MemoryLocation::CpuToGpu, "overlay staging")?;
        staging.mapped()[..pixels.len()].copy_from_slice(pixels);
        let (d, image, src) = (ctx.device.clone(), img.image, staging.buf);
        let none = (vk::PipelineStageFlags2::NONE, vk::AccessFlags2::NONE);
        let write = (vk::PipelineStageFlags2::COPY, vk::AccessFlags2::TRANSFER_WRITE);
        let read = (vk::PipelineStageFlags2::FRAGMENT_SHADER, vk::AccessFlags2::SHADER_SAMPLED_READ);
        ctx.once(|cb| unsafe {
            image_barrier(&d, cb, image, vk::ImageAspectFlags::COLOR, vk::ImageLayout::UNDEFINED, vk::ImageLayout::TRANSFER_DST_OPTIMAL, none, write);
            let region = [vk::BufferImageCopy::default()
                .image_subresource(vk::ImageSubresourceLayers::default().aspect_mask(vk::ImageAspectFlags::COLOR).layer_count(1))
                .image_extent(vk::Extent3D { width, height, depth: 1 })];
            d.cmd_copy_buffer_to_image(cb, src, image, vk::ImageLayout::TRANSFER_DST_OPTIMAL, &region);
            image_barrier(&d, cb, image, vk::ImageAspectFlags::COLOR, vk::ImageLayout::TRANSFER_DST_OPTIMAL, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL, write, read);
        })?;
        ctx.free_buffer(staging);
        Ok(img)
    }

    /// Rasterizes the faces, packs them in rows and uploads the atlas.
    fn build_font(&mut self, r: &mut Renderer, text_px: &[f32]) -> Result<Atlas> {
        if text_px.is_empty() || text_px.len() > MAX_FACES {
            bail!("the overlay takes 1 to {MAX_FACES} text sizes");
        }
        let width = ATLAS_WIDTH;
        let mut pixels = vec![0u8; (width * 64) as usize];
        let mut rows = 64u32;
        for y in 0..WHITE {
            for x in 0..WHITE {
                pixels[(y * width + x) as usize] = 255;
            }
        }
        // The pen: where the next glyph goes, and the height of its row.
        let (mut x, mut y, mut row) = (WHITE + 1, 0u32, WHITE + 1);
        let mut faces = [None; MAX_FACES];
        // Texel rectangles first, then 0..1 coordinates once the height is known.
        let mut placed = [[[0u32; 4]; GLYPHS]; MAX_FACES];
        for (f, &px) in text_px.iter().enumerate() {
            let px = px.clamp(6.0, 200.0).round();
            let lines = self.font.horizontal_line_metrics(px).context("the overlay font has no horizontal metrics")?;
            let ascent = lines.ascent.round();
            let mut face = Face { line: (lines.ascent - lines.descent).ceil(), digit: 0.0, glyphs: [Glyph::default(); GLYPHS] };
            for g in 0..GLYPHS {
                let c = char::from(FIRST_CHAR + g as u8);
                let (m, bitmap) = self.font.rasterize(c, px);
                let (w, h) = (m.width as u32, m.height as u32);
                if w + 2 > width {
                    bail!("overlay text of {px} px does not fit the atlas");
                }
                if x + w + 1 > width {
                    (x, y, row) = (0, y + row, 0);
                }
                row = row.max(h + 1);
                while y + row > rows {
                    rows *= 2;
                    pixels.resize((width * rows) as usize, 0);
                }
                for line in 0..h {
                    let at = ((y + line) * width + x) as usize;
                    pixels[at..at + w as usize].copy_from_slice(&bitmap[(line * w) as usize..((line + 1) * w) as usize]);
                }
                placed[f][g] = [x, y, w, h];
                face.glyphs[g] = Glyph { uv: [0.0; 4], offset: [m.xmin as f32, ascent - m.ymin as f32 - h as f32], size: [w as f32, h as f32], advance: m.advance_width };
                if c.is_ascii_digit() {
                    face.digit = face.digit.max(m.advance_width.ceil());
                }
                x += w + 1;
            }
            faces[f] = Some(face);
        }
        if rows > 8192 {
            bail!("the overlay text sizes need a {width}x{rows} atlas");
        }
        let (aw, ah) = (width as f32, rows as f32);
        for (f, face) in faces.iter_mut().enumerate() {
            if let Some(face) = face {
                for (g, glyph) in face.glyphs.iter_mut().enumerate() {
                    let [x, y, w, h] = placed[f][g].map(|v| v as f32);
                    glyph.uv = [x / aw, y / ah, (x + w) / aw, (y + h) / ah];
                }
            }
        }
        let img = Self::texture(r, &pixels, width, rows, vk::Format::R8_UNORM, "overlay font atlas")?;
        // Sampled as white with the coverage as alpha.
        let view = unsafe {
            r.ctx.device.create_image_view(
                &vk::ImageViewCreateInfo::default()
                    .image(img.image)
                    .view_type(vk::ImageViewType::TYPE_2D)
                    .format(vk::Format::R8_UNORM)
                    .components(vk::ComponentMapping { r: vk::ComponentSwizzle::ONE, g: vk::ComponentSwizzle::ONE, b: vk::ComponentSwizzle::ONE, a: vk::ComponentSwizzle::R })
                    .subresource_range(vk::ImageSubresourceRange::default().aspect_mask(vk::ImageAspectFlags::COLOR).level_count(1).layer_count(1)),
                None,
            )?
        };
        self.faces = faces;
        self.white_uv = [WHITE as f32 * 0.5 / aw, WHITE as f32 * 0.5 / ah];
        Ok(Atlas { img: Some(img), view, own_view: true, sdf: 0.0, size: [width, rows] })
    }

    fn pipeline(&mut self, d: &ash::Device, format: vk::Format) -> Result<vk::Pipeline> {
        if let Some((_, p)) = self.pipelines.iter().find(|(f, _)| *f == format) {
            return Ok(*p);
        }
        let make = |modules: [vk::ShaderModule; 2], bindings: &[vk::VertexInputBindingDescription], attributes: &[vk::VertexInputAttributeDescription], layout: vk::PipelineLayout| -> Result<vk::Pipeline> {
            let stages = [
                vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::VERTEX).module(modules[0]).name(c"main"),
                vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::FRAGMENT).module(modules[1]).name(c"main"),
            ];
            let vertex_input = vk::PipelineVertexInputStateCreateInfo::default().vertex_binding_descriptions(bindings).vertex_attribute_descriptions(attributes);
            let assembly = vk::PipelineInputAssemblyStateCreateInfo::default().topology(vk::PrimitiveTopology::TRIANGLE_LIST);
            let viewport = vk::PipelineViewportStateCreateInfo::default().viewport_count(1).scissor_count(1);
            let raster = vk::PipelineRasterizationStateCreateInfo::default().polygon_mode(vk::PolygonMode::FILL).cull_mode(vk::CullModeFlags::NONE).line_width(1.0);
            let multisample = vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(vk::SampleCountFlags::TYPE_1);
            let blend_att = [vk::PipelineColorBlendAttachmentState::default()
                .blend_enable(true)
                .src_color_blend_factor(vk::BlendFactor::SRC_ALPHA)
                .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
                .color_blend_op(vk::BlendOp::ADD)
                .src_alpha_blend_factor(vk::BlendFactor::ONE)
                .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
                .alpha_blend_op(vk::BlendOp::ADD)
                .color_write_mask(vk::ColorComponentFlags::RGBA)];
            let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&blend_att);
            let dynamic_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
            let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);
            let depth = vk::PipelineDepthStencilStateCreateInfo::default();
            let formats = [format];
            let mut rendering = vk::PipelineRenderingCreateInfo::default().color_attachment_formats(&formats);
            let info = [vk::GraphicsPipelineCreateInfo::default()
                .stages(&stages)
                .vertex_input_state(&vertex_input)
                .input_assembly_state(&assembly)
                .viewport_state(&viewport)
                .rasterization_state(&raster)
                .multisample_state(&multisample)
                .depth_stencil_state(&depth)
                .color_blend_state(&blend)
                .dynamic_state(&dynamic)
                .layout(layout)
                .push_next(&mut rendering)];
            Ok(unsafe { d.create_graphics_pipelines(vk::PipelineCache::null(), &info, None) }.map_err(|(_, e)| e).context("overlay pipeline")?[0])
        };
        let p = make(
            self.modules,
            &[vk::VertexInputBindingDescription::default().binding(0).stride(size_of::<Vertex>() as u32).input_rate(vk::VertexInputRate::VERTEX)],
            &[
                vk::VertexInputAttributeDescription::default().location(0).format(vk::Format::R32G32_SFLOAT).offset(0),
                vk::VertexInputAttributeDescription::default().location(1).format(vk::Format::R32G32_SFLOAT).offset(8),
                vk::VertexInputAttributeDescription::default().location(2).format(vk::Format::R8G8B8A8_UNORM).offset(16),
            ],
            self.layout,
        )?;
        // The line set: one instance per segment, six vertices made in the shader.
        let lines = make(
            self.line_modules,
            &[vk::VertexInputBindingDescription::default().binding(0).stride(size_of::<MapSeg>() as u32).input_rate(vk::VertexInputRate::INSTANCE)],
            &[
                vk::VertexInputAttributeDescription::default().location(0).format(vk::Format::R32G32B32A32_SFLOAT).offset(0),
                vk::VertexInputAttributeDescription::default().location(1).format(vk::Format::R32G32_SFLOAT).offset(16),
                vk::VertexInputAttributeDescription::default().location(2).format(vk::Format::R8G8B8A8_UNORM).offset(24),
            ],
            self.line_layout,
        )?;
        self.pipelines.push((format, p));
        self.line_pipelines.push((format, lines));
        Ok(p)
    }

    // ---- a frame's quads ----------------------------------------------------

    /// Starts a frame's overlay for a window of this size in pixels; forgets
    /// the quads of the frame before.
    pub fn begin(&mut self, width: f32, height: f32) {
        self.quads = 0;
        self.mesh.clear();
        self.batch_count = 0;
        self.size = [width.max(1.0), height.max(1.0)];
        self.clip = NO_CLIP;
        self.built += 1;
    }

    /// Cuts the quads added from now on to a rectangle in window pixels (x, y,
    /// width, height); `None` ends the cut. A frame starts without one.
    pub fn clip(&mut self, rect: Option<[f32; 4]>) {
        self.clip = rect.unwrap_or(NO_CLIP);
    }

    /// One quad: corners in the order top left, top right, bottom left, bottom right.
    fn quad4(&mut self, atlas: usize, p: [[f32; 2]; 4], [u0, v0, u1, v1]: [f32; 4], color: [u8; 4]) {
        let n = self.quads as usize;
        if n == MAX_QUADS || atlas >= self.atlases.len() {
            self.dropped += 1;
            return;
        }
        let now = self.clip;
        match self.batch_count.checked_sub(1).map(|i| &mut self.batches[i]) {
            Some(Batch::Quads { atlas: a, count, clip, .. }) if usize::from(*a) == atlas && *clip == now => *count += 1,
            _ => {
                if self.batch_count == MAX_BATCHES {
                    self.dropped += 1;
                    return;
                }
                self.batches[self.batch_count] = Batch::Quads { atlas: atlas as u8, first: n as u32, count: 1, clip: self.clip };
                self.batch_count += 1;
            }
        }
        let at = n * 4;
        self.vertices[at] = Vertex { pos: p[0], uv: [u0, v0], color };
        self.vertices[at + 1] = Vertex { pos: p[1], uv: [u1, v0], color };
        self.vertices[at + 2] = Vertex { pos: p[2], uv: [u0, v1], color };
        self.vertices[at + 3] = Vertex { pos: p[3], uv: [u1, v1], color };
        self.quads = n as u32 + 1;
    }

    fn quad(&mut self, atlas: usize, [x, y, w, h]: [f32; 4], uv: [f32; 4], color: [u8; 4]) {
        self.quad4(atlas, [[x, y], [x + w, y], [x, y + h], [x + w, y + h]], uv, color);
    }

    /// A solid rectangle.
    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: [u8; 4]) {
        let [u, v] = self.white_uv;
        self.quad(0, [x, y, w, h], [u, v, u, v], color);
    }

    /// A solid four-cornered shape: top left, top right, bottom left, bottom right.
    pub fn solid(&mut self, corners: [[f32; 2]; 4], color: [u8; 4]) {
        let [u, v] = self.white_uv;
        self.quad4(0, corners, [u, v, u, v], color);
    }

    /// Part of an atlas (`uv` is u0, v0, u1, v1 in 0..1) stretched over a
    /// rectangle, multiplied by `color` (white leaves it as it is).
    pub fn image(&mut self, atlas: AtlasId, x: f32, y: f32, w: f32, h: f32, uv: [f32; 4], color: [u8; 4]) {
        self.quad(usize::from(atlas.0), [x, y, w, h], uv, color);
    }

    /// [`Overlay::image`] onto any four corners (top left, top right, bottom
    /// left, bottom right): a turned needle or arrow.
    pub fn image_corners(&mut self, atlas: AtlasId, corners: [[f32; 2]; 4], uv: [f32; 4], color: [u8; 4]) {
        self.quad4(usize::from(atlas.0), corners, uv, color);
    }

    /// Draws `count` segments of the line set from `first`, placed by `view`,
    /// over what was added before and under what comes after.
    pub fn lines(&mut self, first: u32, count: u32, view: &LineView) {
        self.line_batch(first, count, view, false);
    }

    /// Appends segments to the second, small line set: the one that grows while
    /// running (roads the truck has driven). It holds [`MAX_ADDED_LINES`];
    /// false when these do not fit, and none of them is taken. Segments already
    /// in it never change, so frames still on the GPU are not disturbed.
    pub fn add_lines(&mut self, segments: &[MapSeg]) -> bool {
        let at = self.added_count as usize;
        if at + segments.len() > MAX_ADDED_LINES {
            return false;
        }
        let bytes: &[u8] = bytemuck::cast_slice(segments);
        let start = at * size_of::<MapSeg>();
        self.added.mapped()[start..start + bytes.len()].copy_from_slice(bytes);
        self.added_count += segments.len() as u32;
        true
    }

    /// Segments in the second line set.
    pub fn added_line_count(&self) -> u32 {
        self.added_count
    }

    /// [`Overlay::lines`] for the second line set ([`Overlay::add_lines`]).
    pub fn added_lines(&mut self, first: u32, count: u32, view: &LineView) {
        self.line_batch(first, count, view, true);
    }

    fn line_batch(&mut self, first: u32, count: u32, view: &LineView, added: bool) {
        let have = if added { self.added_count } else { self.line_count() };
        if count == 0 || first >= have {
            return;
        }
        if self.batch_count == MAX_BATCHES {
            self.dropped += 1;
            return;
        }
        let lin = |c: u8| {
            let c = f32::from(c) / 255.0;
            if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        };
        let push = LinePush {
            scale: [2.0 / self.size[0], 2.0 / self.size[1]],
            origin: view.origin,
            center: view.center,
            rot: [view.turn.cos(), view.turn.sin()],
            zoom: view.zoom,
            width_scale: view.width_scale,
            min_half_px: view.min_half_px,
            grow_px: view.grow_px,
            over: [lin(view.over[0]), lin(view.over[1]), lin(view.over[2]), f32::from(view.over[3]) / 255.0],
            tilt: [view.tilt, view.squeeze],
            // The shader takes a finite number: past 1e30 nothing is cut.
            far: view.far.min(1.0e30),
            end_reach: view.end_reach,
        };
        self.batches[self.batch_count] = Batch::Lines { first, count: count.min(have - first), clip: view.clip, push, added };
        self.batch_count += 1;
    }

    /// Height of a line of text of this face, pixels (0 for a face that is not there).
    pub fn line_height(&self, face: usize) -> f32 {
        self.faces.get(face).copied().flatten().map_or(0.0, |f| f.line)
    }

    /// Width of the widest digit of this face, pixels: the step of a number field.
    pub fn digit_width(&self, face: usize) -> f32 {
        self.faces.get(face).copied().flatten().map_or(0.0, |f| f.digit)
    }

    /// [`Overlay::text`] ending at `right` instead of starting at a left edge.
    pub fn text_right(&mut self, face: usize, right: f32, y: f32, color: [u8; 4], s: &str) {
        let w = self.text_width(face, s);
        self.text(face, right - w, y, color, s);
    }

    /// Width of `s` in this face, pixels.
    pub fn text_width(&self, face: usize, s: &str) -> f32 {
        let Some(Some(f)) = self.faces.get(face) else { return 0.0 };
        s.chars().map(|c| f.glyphs[glyph_index(c)].advance).sum()
    }

    /// One line of text with its top left corner at `x`, `y` (the line is
    /// [`Overlay::line_height`] tall). Characters outside printable ASCII
    /// come out as `?`. Returns the x where the text ends.
    pub fn text(&mut self, face: usize, x: f32, y: f32, color: [u8; 4], s: &str) -> f32 {
        let Some(Some(f)) = self.faces.get(face).copied() else { return x };
        let (mut pen, y) = (x.round(), y.round());
        for c in s.chars() {
            let g = &f.glyphs[glyph_index(c)];
            if g.size[0] > 0.0 {
                self.quad(0, [pen.round() + g.offset[0], y + g.offset[1], g.size[0], g.size[1]], g.uv, color);
            }
            pen += g.advance;
        }
        pen
    }

    /// GPU time of the overlay in the last presented frame, ms.
    pub fn gpu_ms(&self) -> f64 {
        self.gpu_ms
    }

    /// Quads of the frame being built.
    pub fn quad_count(&self) -> u32 {
        self.quads
    }

    // ---- drawing --------------------------------------------------------------

    /// Copies the frame's quads to the GPU buffer. The caller has made sure
    /// no command buffer that draws the overlay is still running.
    pub(crate) fn upload(&mut self) {
        if self.uploaded == self.built {
            return;
        }
        let bytes: &[u8] = bytemuck::cast_slice(&self.vertices[..self.quads as usize * 4]);
        self.mesh.upload();
        self.vbuf.mapped()[..bytes.len()].copy_from_slice(bytes);
        self.uploaded = self.built;
    }

    /// Reads the GPU time of the last stamped draw. The caller has waited for
    /// that command buffer.
    pub(crate) fn collect(&mut self, d: &ash::Device, timestamp_period: f32) {
        if !std::mem::take(&mut self.stamped) {
            return;
        }
        let mut stamps = [0u64; 2];
        if unsafe { d.get_query_pool_results(self.queries, 0, &mut stamps, vk::QueryResultFlags::TYPE_64) }.is_ok() {
            self.gpu_ms = stamps[1].saturating_sub(stamps[0]) as f64 * f64::from(timestamp_period) / 1e6;
            wts_trace::gpu_time("gpu overlay", self.gpu_ms);
        }
    }

    /// Makes sure the pipeline for a target format exists (the first frame on a new format).
    pub(crate) fn prepare(&mut self, d: &ash::Device, format: vk::Format) -> Result<()> {
        self.pipeline(d, format).map(|_| ())
    }

    /// Records the draws onto `view` (in the colour-attachment layout), over
    /// what is there. `stamp` times it for [`Overlay::gpu_ms`].
    pub(crate) fn record(&mut self, d: &ash::Device, cb: vk::CommandBuffer, view: vk::ImageView, extent: vk::Extent2D, format: vk::Format, stamp: bool) {
        let Some(&(_, pipeline)) = self.pipelines.iter().find(|(f, _)| *f == format) else { return };
        unsafe {
            if stamp {
                d.cmd_reset_query_pool(cb, self.queries, 0, 2);
                d.cmd_write_timestamp2(cb, vk::PipelineStageFlags2::ALL_COMMANDS, self.queries, 0);
                self.stamped = true;
            }
            let color_att = [vk::RenderingAttachmentInfo::default().image_view(view).image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL).load_op(vk::AttachmentLoadOp::LOAD).store_op(vk::AttachmentStoreOp::STORE)];
            let area = vk::Rect2D { offset: vk::Offset2D::default(), extent };
            d.cmd_begin_rendering(cb, &vk::RenderingInfo::default().render_area(area).layer_count(1).color_attachments(&color_att));
            if self.batch_count > 0 {
                let line_pipeline = self.line_pipelines.iter().find(|(f, _)| *f == format).map(|p| p.1);
                d.cmd_set_viewport(cb, 0, &[vk::Viewport { x: 0.0, y: 0.0, width: extent.width as f32, height: extent.height as f32, min_depth: 0.0, max_depth: 1.0 }]);
                d.cmd_set_scissor(cb, 0, &[area]);
                d.cmd_bind_index_buffer(cb, self.ibuf.buf, 0, vk::IndexType::UINT16);
                // Window pixels to target pixels (a picture's target can be another size).
                let (sx, sy) = (extent.width as f32 / self.size[0], extent.height as f32 / self.size[1]);
                // 0 nothing bound, 1 the quad pipeline, 2 the line pipeline.
                let mut bound = 0;
                for batch in &self.batches[..self.batch_count] {
                    match *batch {
                        Batch::Quads { atlas, first, count, clip } => {
                            if bound != 1 {
                                d.cmd_bind_pipeline(cb, vk::PipelineBindPoint::GRAPHICS, pipeline);
                                d.cmd_bind_vertex_buffers(cb, 0, &[self.vbuf.buf], &[0]);
                                bound = 1;
                            }
                            if clip[2] < 0.0 {
                                d.cmd_set_scissor(cb, 0, &[area]);
                            } else {
                                let x0 = (clip[0] * sx).floor().clamp(0.0, extent.width as f32);
                                let y0 = (clip[1] * sy).floor().clamp(0.0, extent.height as f32);
                                let x1 = ((clip[0] + clip[2]) * sx).ceil().clamp(x0, extent.width as f32);
                                let y1 = ((clip[1] + clip[3]) * sy).ceil().clamp(y0, extent.height as f32);
                                d.cmd_set_scissor(cb, 0, &[vk::Rect2D { offset: vk::Offset2D { x: x0 as i32, y: y0 as i32 }, extent: vk::Extent2D { width: (x1 - x0) as u32, height: (y1 - y0) as u32 } }]);
                            }
                            let push = [2.0 / self.size[0], 2.0 / self.size[1], self.atlases[usize::from(atlas)].sdf, 0.0];
                            d.cmd_push_constants(cb, self.layout, vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT, 0, bytemuck::bytes_of(&push));
                            d.cmd_bind_descriptor_sets(cb, vk::PipelineBindPoint::GRAPHICS, self.layout, 0, &[self.sets[usize::from(atlas)]], &[]);
                            d.cmd_draw_indexed(cb, count * 6, 1, first * 6, 0, 0);
                        }
                        Batch::Mesh { atlas, first_index, count, base_vertex, clip } => {
                            // `NO_CLIP` (a negative width) is "no cut": the whole window, as for quads.
                            let (x0, y0, x1, y1) = if clip[2] < 0.0 {
                                (0.0, 0.0, extent.width as f32, extent.height as f32)
                            } else {
                                let x0 = (clip[0] * sx).floor().clamp(0.0, extent.width as f32);
                                let y0 = (clip[1] * sy).floor().clamp(0.0, extent.height as f32);
                                (x0, y0, ((clip[0] + clip[2]) * sx).ceil().clamp(x0, extent.width as f32), ((clip[1] + clip[3]) * sy).ceil().clamp(y0, extent.height as f32))
                            };
                            if x1 <= x0 || y1 <= y0 {
                                continue;
                            }
                            d.cmd_bind_pipeline(cb, vk::PipelineBindPoint::GRAPHICS, pipeline);
                            d.cmd_bind_vertex_buffers(cb, 0, &[self.mesh.vbuf.buf], &[0]);
                            d.cmd_bind_index_buffer(cb, self.mesh.ibuf.buf, 0, vk::IndexType::UINT32);
                            d.cmd_set_scissor(cb, 0, &[vk::Rect2D { offset: vk::Offset2D { x: x0 as i32, y: y0 as i32 }, extent: vk::Extent2D { width: (x1 - x0) as u32, height: (y1 - y0) as u32 } }]);
                            let push = [2.0 / self.size[0], 2.0 / self.size[1], self.atlases[usize::from(atlas)].sdf, 0.0];
                            d.cmd_push_constants(cb, self.layout, vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT, 0, bytemuck::bytes_of(&push));
                            d.cmd_bind_descriptor_sets(cb, vk::PipelineBindPoint::GRAPHICS, self.layout, 0, &[self.sets[usize::from(atlas)]], &[]);
                            d.cmd_draw_indexed(cb, count, 1, first_index, base_vertex, 0);
                            // The quads that follow use the shared 16-bit index buffer and their own vertices.
                            d.cmd_bind_index_buffer(cb, self.ibuf.buf, 0, vk::IndexType::UINT16);
                            bound = 0;
                        }
                        Batch::Lines { first, count, clip, push, added } => {
                            let (Some(lp), Some(buf)) = (line_pipeline, if added { Some(&self.added) } else { self.lines.as_ref().map(|l| &l.0) }) else { continue };
                            // 2 the line pipeline with the map's line set, 3 with the added one.
                            let want = if added { 3 } else { 2 };
                            let x0 = (clip[0] * sx).floor().clamp(0.0, extent.width as f32);
                            let y0 = (clip[1] * sy).floor().clamp(0.0, extent.height as f32);
                            let x1 = ((clip[0] + clip[2]) * sx).ceil().clamp(x0, extent.width as f32);
                            let y1 = ((clip[1] + clip[3]) * sy).ceil().clamp(y0, extent.height as f32);
                            if x1 <= x0 || y1 <= y0 {
                                continue;
                            }
                            if bound != want {
                                d.cmd_bind_pipeline(cb, vk::PipelineBindPoint::GRAPHICS, lp);
                                d.cmd_bind_vertex_buffers(cb, 0, &[buf.buf], &[0]);
                                bound = want;
                            }
                            d.cmd_set_scissor(cb, 0, &[vk::Rect2D { offset: vk::Offset2D { x: x0 as i32, y: y0 as i32 }, extent: vk::Extent2D { width: (x1 - x0) as u32, height: (y1 - y0) as u32 } }]);
                            d.cmd_push_constants(cb, self.line_layout, vk::ShaderStageFlags::VERTEX, 0, bytemuck::bytes_of(&push));
                            d.cmd_draw(cb, 6, count, 0, first);
                        }
                    }
                }
            }
            d.cmd_end_rendering(cb);
            if stamp {
                d.cmd_write_timestamp2(cb, vk::PipelineStageFlags2::ALL_COMMANDS, self.queries, 1);
            }
        }
    }

    /// Draws the frame's quads onto the renderer's colour image, stretched to
    /// its size, so that [`Renderer::read_rgba`] returns the frame with the
    /// overlay. For pictures: it submits and waits, and the text is only
    /// sharp when the frame and the window are the same size.
    pub fn draw_on_frame(&mut self, r: &mut Renderer) -> Result<()> {
        wts_trace::zone!("overlay on frame");
        let d = r.ctx.device.clone();
        if self.uploaded != self.built {
            // Not presented this frame: nothing else is using the vertex buffer once the GPU is idle.
            unsafe { d.device_wait_idle()? };
            self.upload();
        }
        let ss = r.opts.supersample;
        let extent = vk::Extent2D { width: r.opts.width * ss, height: r.opts.height * ss };
        let (image, view) = (r.color.image, r.color.view);
        let read = (vk::PipelineStageFlags2::COPY | vk::PipelineStageFlags2::BLIT, vk::AccessFlags2::TRANSFER_READ);
        let draw = (vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT, vk::AccessFlags2::COLOR_ATTACHMENT_READ | vk::AccessFlags2::COLOR_ATTACHMENT_WRITE);
        r.ctx.once(|cb| {
            image_barrier(&d, cb, image, vk::ImageAspectFlags::COLOR, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL, read, draw);
            self.record(&d, cb, view, extent, COLOR, false);
            image_barrier(&d, cb, image, vk::ImageAspectFlags::COLOR, vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, draw, read);
        })
    }

    /// Frees everything. Call it before the renderer is dropped.
    pub fn destroy(mut self, r: &mut Renderer) {
        let d = r.ctx.device.clone();
        unsafe {
            let _ = d.device_wait_idle();
            for (_, p) in self.pipelines.drain(..).chain(self.line_pipelines.drain(..)) {
                d.destroy_pipeline(p, None);
            }
            d.destroy_pipeline_layout(self.layout, None);
            d.destroy_pipeline_layout(self.line_layout, None);
            for m in self.modules.into_iter().chain(self.line_modules) {
                d.destroy_shader_module(m, None);
            }
            d.destroy_descriptor_pool(self.pool, None);
            d.destroy_descriptor_set_layout(self.set_layout, None);
            d.destroy_sampler(self.sampler, None);
            d.destroy_query_pool(self.queries, None);
        }
        for a in self.atlases.drain(..) {
            Self::free_atlas(r, a);
        }
        let Overlay { vbuf, ibuf, lines, added, mesh, .. } = self;
        mesh.free(&mut r.ctx);
        if let Some((b, _)) = lines {
            r.ctx.free_buffer(b);
        }
        r.ctx.free_buffer(added);
        r.ctx.free_buffer(vbuf);
        r.ctx.free_buffer(ibuf);
    }
}

fn glyph_index(c: char) -> usize {
    let c = if (' '..='~').contains(&c) { c } else { '?' };
    c as usize - usize::from(FIRST_CHAR)
}

#[cfg(test)]
mod line_view_tests {
    use super::LineView;

    fn view(tilt: f32, squeeze: f32) -> LineView {
        LineView { clip: [0.0, 0.0, 400.0, 400.0], origin: [200.0, 300.0], center: [1000.0, 2000.0], turn: 0.0, zoom: 2.0, width_scale: 1.0, min_half_px: 0.0, grow_px: 0.0, over: [0; 4], tilt, squeeze, far: f32::INFINITY, end_reach: 0.6 }
    }

    #[test]
    fn the_flat_view_places_points_by_zoom_alone() {
        let v = view(0.0, 1.0);
        assert_eq!(v.window(v.ground([1000.0, 2000.0])), Some([200.0, 300.0]));
        assert_eq!(v.window(v.ground([1010.0, 1950.0])), Some([220.0, 200.0]));
    }

    #[test]
    fn the_tilted_view_narrows_towards_its_horizon_and_drops_what_is_behind_the_eye() {
        // An eye pitched 40 degrees down with a focal length of 194 pixels.
        let (sin, cos) = 40.0f32.to_radians().sin_cos();
        let v = view(cos / 194.0, sin);
        let horizon = 300.0 - 194.0 * (sin / cos);
        // The centre stays where it is.
        assert_eq!(v.window(v.ground([1000.0, 2000.0])), Some([200.0, 300.0]));
        // Two points 10 m to the right, at the centre and 500 m up the window: the far one is nearer the middle.
        let near = v.window(v.ground([1010.0, 2000.0])).unwrap();
        let far = v.window(v.ground([1010.0, 1500.0])).unwrap();
        assert!((near[0] - 220.0).abs() < 1e-3);
        assert!(far[0] > 200.0 && far[0] < near[0]);
        // Far points come down onto the horizon and never pass it.
        let very_far = v.window(v.ground([1000.0, -1.0e6])).unwrap();
        assert!(far[1] > horizon && very_far[1] > horizon && very_far[1] - horizon < 0.1, "{far:?} {very_far:?} {horizon}");
        // Behind the eye: not placed, and a segment that crosses is cut in front of it.
        let behind = v.ground([1000.0, 2400.0]);
        assert_eq!(v.window(behind), None);
        let (a, b) = v.in_front(v.ground([1000.0, 1900.0]), behind).unwrap();
        assert!(v.window(a).is_some() && v.window(b).is_some());
        assert_eq!(v.in_front(behind, v.ground([1005.0, 2500.0])), None);
    }

    #[test]
    fn the_far_plane_drops_and_cuts_what_lies_past_it() {
        let (sin, cos) = 40.0f32.to_radians().sin_cos();
        let v = super::LineView { far: 2.0, ..view(cos / 194.0, sin) };
        // Depth 2 is 194 / cos ground pixels up the window, 126.6 m at 2 pixels per metre.
        let up = |m: f32| v.ground([1000.0, 2000.0 - m]);
        assert!(v.window(up(120.0)).is_some());
        assert_eq!(v.window(up(130.0)), None);
        let (a, b) = v.in_front(up(0.0), up(300.0)).unwrap();
        assert_eq!(a, up(0.0));
        assert!(v.window(b).is_some() && (v.depth(b) - 2.0).abs() < 0.01, "{}", v.depth(b));
        assert_eq!(v.in_front(up(200.0), up(300.0)), None);
    }
}
