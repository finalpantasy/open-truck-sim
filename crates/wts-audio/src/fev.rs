//! Reader for the event data of an FMOD Studio `.bank` file: the `LIST:PROJ`
//! part that says which samples an event plays and how parameters drive them.
//!
//! Clean room: the layout below was worked out from the player's own bank
//! files alone (bytes, sizes and how values differ between hundreds of banks)
//! plus the public sources listed here. No FMOD or game binary was read and
//! the FMOD runtime is never loaded. `docs/audio-bank-format.md` lists every
//! field with the observation that supports it and how sure we are; anything
//! not listed there as decoded is kept as raw bytes and never interpreted.
//!
//! Public sources:
//! - RIFF container (chunk id, little-endian size, pad to even, `LIST` with a
//!   type): Microsoft/IBM "Multimedia Programming Interface and Data
//!   Specifications 1.0", 1991.
//! - That a bank is `RIFF`/`FEV ` with `FMT `, `LIST:PROJ` and `SND `, and the
//!   `SNDH` chunk: vgmstream `src/meta/fsb5_fev.c`
//!   (<https://github.com/vgmstream/vgmstream>).
//! - The concepts the chunks hold (event, timeline, parameter sheet, track,
//!   instrument, multi instrument and playlist, automation curve, modulator,
//!   auto-pitch with a root value, loop region, transition, group/return/master
//!   bus, GUIDs): FMOD Studio User Manual, <https://www.fmod.com/docs/2.03/studio/>
//!   (pages "Authoring Events", "Instrument Reference", "Parameters",
//!   "Modulator Reference", "Mixing").
//! - Which parameters the game sends (`rpm`, `load`, `play`, ...): SCS modding
//!   wiki, <https://modding.scssoft.com/wiki/Documentation/Engine/Sound>.
//! - The `.bank.guids` text file (one `{guid} path` per line) is FMOD Studio's
//!   own documented GUID export.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::ops::Range;

use anyhow::{Result, anyhow, bail, ensure};

// ---------------------------------------------------------------- chunk tree

/// One chunk of the bank's chunk tree, in file order.
#[derive(Debug, Clone)]
pub struct Chunk {
    /// Four-character id; for a `LIST` the list type.
    pub id: [u8; 4],
    /// True for a `LIST`: its children follow with `depth + 1`.
    pub list: bool,
    pub depth: usize,
    /// The chunk's data (for a list: everything after the list type).
    pub data: Range<usize>,
}

impl Chunk {
    pub fn name(&self) -> String {
        String::from_utf8_lossy(&self.id).into_owned()
    }
}

/// Lists deeper than this are refused (the games' banks reach depth 5).
const MAX_DEPTH: usize = 16;
/// Chunk count cap, so a hostile file cannot make the walk allocate without bound.
const MAX_CHUNKS: usize = 4_000_000;

/// Every chunk of a bank, depth first. Fails on anything that is not a
/// well-formed `RIFF`/`FEV ` tree; never panics.
pub fn chunks(b: &[u8]) -> Result<Vec<Chunk>> {
    ensure!(b.len() >= 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"FEV ", "not an FMOD Studio bank (RIFF FEV)");
    let size = u32::from_le_bytes([b[4], b[5], b[6], b[7]]) as usize;
    ensure!(size >= 4 && size - 4 <= b.len() - 12, "RIFF size {size} runs past the file ({} bytes)", b.len());
    let mut out = Vec::new();
    walk(b, 12, 8 + size, 0, &mut out)?;
    Ok(out)
}

fn walk(b: &[u8], mut at: usize, end: usize, depth: usize, out: &mut Vec<Chunk>) -> Result<()> {
    ensure!(depth < MAX_DEPTH, "chunk tree deeper than {MAX_DEPTH}");
    while at < end {
        ensure!(end - at >= 8, "{} stray bytes at {at:#x} where a chunk header should be", end - at);
        ensure!(out.len() < MAX_CHUNKS, "more than {MAX_CHUNKS} chunks");
        let id = [b[at], b[at + 1], b[at + 2], b[at + 3]];
        let size = u32::from_le_bytes([b[at + 4], b[at + 5], b[at + 6], b[at + 7]]) as usize;
        ensure!(size <= end - at - 8, "chunk {:?} at {at:#x} ({size} bytes) runs past its parent", String::from_utf8_lossy(&id));
        let stop = at + 8 + size;
        if &id == b"LIST" {
            ensure!(size >= 4, "LIST at {at:#x} has no type");
            let kind = [b[at + 8], b[at + 9], b[at + 10], b[at + 11]];
            out.push(Chunk { id: kind, list: true, depth, data: at + 12..stop });
            walk(b, at + 12, stop, depth + 1, out)?;
        } else {
            out.push(Chunk { id, list: false, depth, data: at + 8..stop });
        }
        // Chunks are padded to an even offset; the pad byte may be missing at the very end.
        at = (stop + (size & 1)).min(end.max(stop));
    }
    Ok(())
}

// ---------------------------------------------------------------- GUID

/// A GUID as stored in the bank: 16 bytes in the Microsoft layout (first three
/// fields little-endian), so `{704a0df9-5d32-4ef5-...}` is stored `f9 0d 4a 70 32 5d f5 4e ...`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Guid(pub [u8; 16]);

impl Guid {
    /// Parses `{xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx}` (braces optional).
    pub fn parse(s: &str) -> Option<Guid> {
        if s.bytes().any(|c| !(c.is_ascii_hexdigit() || matches!(c, b'{' | b'}' | b'-'))) {
            return None;
        }
        let h: Vec<u8> = s.bytes().filter(|c| c.is_ascii_hexdigit()).collect();
        if h.len() != 32 {
            return None;
        }
        let mut t = [0u8; 16];
        for (i, p) in h.chunks(2).enumerate() {
            t[i] = u8::from_str_radix(std::str::from_utf8(p).ok()?, 16).ok()?;
        }
        Some(Guid([t[3], t[2], t[1], t[0], t[5], t[4], t[7], t[6], t[8], t[9], t[10], t[11], t[12], t[13], t[14], t[15]]))
    }
    pub fn is_zero(&self) -> bool {
        self.0 == [0; 16]
    }
}

impl std::fmt::Display for Guid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let b = &self.0;
        write!(f, "{{{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-", b[3], b[2], b[1], b[0], b[5], b[4], b[7], b[6], b[8], b[9])?;
        for x in &b[10..] {
            write!(f, "{x:02x}")?;
        }
        write!(f, "}}")
    }
}
impl std::fmt::Debug for Guid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self}")
    }
}

// ---------------------------------------------------------------- byte reader

/// Bounds-checked little-endian cursor over one chunk.
struct R<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> R<'a> {
    fn new(b: &'a [u8]) -> Self {
        R { b, at: 0 }
    }
    fn left(&self) -> usize {
        self.b.len() - self.at
    }
    fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        ensure!(n <= self.left(), "cut short: wanted {n} bytes at {:#x}, {} left", self.at, self.left());
        let s = &self.b[self.at..self.at + n];
        self.at += n;
        Ok(s)
    }
    fn u16(&mut self) -> Result<u16> {
        let s = self.bytes(2)?;
        Ok(u16::from_le_bytes([s[0], s[1]]))
    }
    fn u32(&mut self) -> Result<u32> {
        let s = self.bytes(4)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn i32(&mut self) -> Result<i32> {
        Ok(self.u32()? as i32)
    }
    fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_bits(self.u32()?))
    }
    fn guid(&mut self) -> Result<Guid> {
        let s = self.bytes(16)?;
        Ok(Guid(s.try_into().unwrap()))
    }
    fn rest(&mut self) -> Vec<u8> {
        let s = &self.b[self.at..];
        self.at = self.b.len();
        s.to_vec()
    }
    /// A block with a u16 byte count in front.
    fn sized(&mut self) -> Result<R<'a>> {
        let n = self.u16()? as usize;
        Ok(R::new(self.bytes(n)?))
    }
    /// An array header. The u16 in front holds `count * 2 + 1` when every
    /// element has the same size (a u16 element size follows unless the count
    /// is 0), and `count * 2` when each element carries its own u16 size.
    /// Returns one reader per element.
    fn array(&mut self) -> Result<Vec<R<'a>>> {
        let v = self.u16()? as usize;
        let n = v >> 1;
        let mut out = Vec::with_capacity(n.min(1024));
        if v & 1 == 1 {
            if n > 0 {
                let size = self.u16()? as usize;
                ensure!(size > 0 && n * size <= self.left(), "array of {n} x {size} bytes runs past the chunk");
                for _ in 0..n {
                    out.push(R::new(self.bytes(size)?));
                }
            }
        } else {
            for _ in 0..n {
                out.push(self.sized()?);
            }
        }
        Ok(out)
    }
    fn guid_array(&mut self) -> Result<Vec<Guid>> {
        self.array()?.into_iter().map(|mut e| if e.left() == 16 { e.guid() } else { Err(anyhow!("GUID array with {}-byte elements", e.left())) }).collect()
    }
    /// A string: u16 byte count, then the bytes (no terminator).
    fn string(&mut self) -> Result<String> {
        let n = self.u16()? as usize;
        Ok(String::from_utf8_lossy(self.bytes(n)?).into_owned())
    }
    fn done(&self, what: &str) -> Result<()> {
        ensure!(self.left() == 0, "{what}: {} bytes left over at {:#x}", self.left(), self.at);
        Ok(())
    }
}

// ---------------------------------------------------------------- model

/// A test on one parameter: true while `min <= value <= max`.
#[derive(Debug, Clone, PartialEq)]
pub struct Condition {
    /// 0x11 in every condition of both games (a parameter range test).
    pub kind: u32,
    pub parameter: Guid,
    /// 0x5020 or 0x5220 in both games; meaning unknown.
    pub flags: u32,
    pub min: f32,
    pub max: f32,
}

/// Where a mixer object sends its signal.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Routing {
    pub output: Guid,
    pub unknown: [u32; 2],
}

/// `EVTB`: one event.
#[derive(Debug, Clone, Default)]
pub struct Event {
    pub guid: Guid,
    pub timeline: Guid,
    /// The event's input bus (`IBSB`), which routes into the project mixer.
    pub input_bus: Guid,
    /// The event's own master track (`MBSB`).
    pub master_bus: Guid,
    pub flags: u32,
    /// Parameter sheets (`PMLB`).
    pub layouts: Vec<Guid>,
    /// Audio tracks (`GBSB` group buses that feed the event's master track).
    pub tracks: Vec<Guid>,
    pub min_distance: f32,
    pub max_distance: f32,
    /// Length-like number in the fixed block before the tracks; meaning unknown.
    pub unknown_len: u32,
    pub unknown: Vec<u8>,
}

/// An instrument placed on a timeline: plays while the cursor is in `start..start+length`.
#[derive(Debug, Clone, PartialEq)]
pub struct TimelineBox {
    pub instrument: Guid,
    /// In samples at 48,000 per second.
    pub start: u32,
    pub length: u32,
    /// Which of the timeline's arrays held it (0 or 1).
    pub array: u8,
}

/// A region on the timeline that transitions hang from.
#[derive(Debug, Clone, PartialEq)]
pub struct Region {
    pub guid: Guid,
    pub start: u32,
    pub unknown: u16,
    pub length: u32,
}

/// `TLNB`: an event's timeline.
#[derive(Debug, Clone, Default)]
pub struct Timeline {
    pub guid: Guid,
    pub boxes: Vec<TimelineBox>,
    pub regions: Vec<Region>,
    /// Controllers this timeline drives (their curves have x in samples).
    pub controllers: Vec<Guid>,
    pub transitions: Vec<Transition>,
    pub unknown_elems: usize,
}

/// `TRNB`: a jump tied to a [`Region`].
#[derive(Debug, Clone, Default)]
pub struct Transition {
    pub guid: Guid,
    pub region: Guid,
    /// Two equal numbers in every transition seen; a timeline position in samples.
    pub destination: [u32; 2],
    pub conditions: Vec<Condition>,
    pub unknown: Vec<u8>,
}

/// `PMLB`: a parameter sheet: instruments laid out along one parameter.
#[derive(Debug, Clone, Default)]
pub struct Layout {
    pub guid: Guid,
    pub parameter: Guid,
    pub instruments: Vec<Guid>,
    /// Controllers this sheet's parameter drives (their curves have x in parameter units).
    pub controllers: Vec<Guid>,
    pub unknown: Vec<u8>,
}

/// `PRMB`: a parameter definition.
#[derive(Debug, Clone, Default)]
pub struct Parameter {
    pub guid: Guid,
    /// 0 for the parameters the game sets; other values are built-in kinds (16 is "Event Cone Angle").
    pub kind: u32,
    pub flags: u32,
    pub name: String,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub unknown: Vec<u8>,
}

/// What kind of instrument a GUID names.
#[derive(Debug, Clone, PartialEq)]
pub enum InstrumentKind {
    /// `WAIB`: plays one sample.
    Wave { wave: Guid },
    /// `MUIB` + `PLST`: picks one of its entries each time it starts.
    Multi { mode: u32, entries: Vec<(Guid, f32)> },
    /// `CMDB`: a command (kind 0 targets the event itself in every case seen).
    Command { kind: u32, target: Guid },
    /// `EVIB`: plays another event.
    Event { raw: Vec<u8> },
    /// `SLNB`: silence.
    Silence { raw: Vec<u8> },
    /// `SPIB`: an instrument with a playlist that we have not decoded.
    Other { chunk: [u8; 4], raw: Vec<u8> },
}

/// `INST`: the part every instrument shares.
#[derive(Debug, Clone, Default)]
pub struct InstrumentBody {
    /// The timeline that owns the instrument, zero for one on a parameter sheet or in a playlist.
    pub timeline: Guid,
    pub volume_db: f32,
    pub pitch_semitones: f32,
    /// -1 on looping instruments, 0 on one-shots, a small count on a few.
    pub loop_count: i32,
    /// 1 on 2,197 of the 2,390 instruments with `loop_count` -1.
    pub loop_flag: u32,
    pub unknown_20: u32,
    /// 100 on almost all; reads as a trigger chance in percent.
    pub chance: f32,
    pub unknown_28: Guid,
    /// Auto-pitch: the parameter that drives pitch, zero when off.
    pub autopitch_parameter: Guid,
    /// Auto-pitch: the parameter value at which the sample plays at its own pitch.
    pub autopitch_root: f32,
    pub unknown_4c: f32,
    pub unknown_50: u32,
    pub routing: Routing,
    pub unknown_6e: u32,
    pub unknown_72: u32,
    pub unknown_76: u32,
    /// Auto-pitch: the pitch factor at the parameter's minimum (see the format doc).
    pub autopitch_at_min: f32,
    /// The instrument sounds only while all of these hold.
    pub conditions: Vec<Condition>,
}

#[derive(Debug, Clone)]
pub struct Instrument {
    pub guid: Guid,
    pub kind: InstrumentKind,
    pub body: InstrumentBody,
    pub properties: Vec<Property>,
}

/// `WAV `: one sample of the bank's FSB5 image.
#[derive(Debug, Clone, Default)]
pub struct Wave {
    pub guid: Guid,
    /// Index into the FSB5 sample table of the same bank.
    pub sample: u32,
    pub unknown: [u32; 2],
}

/// `PROP`: one automated or modulated property of its owner.
#[derive(Debug, Clone, Default)]
pub struct Property {
    /// 0 volume (dB), 1 pitch (semitones), 4 the crossfade level of an instrument (0 to 1); others not decoded.
    pub id: u32,
    pub kind: u32,
    pub mapping: Guid,
    pub controllers: Vec<Guid>,
    pub unknown: Vec<u8>,
}

/// `CTRL`: ties a curve to a property of a target.
#[derive(Debug, Clone, Default)]
pub struct Controller {
    pub guid: Guid,
    pub target: Guid,
    pub curve: Guid,
    pub property: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CurvePoint {
    /// Raw bits of x: a float in parameter units under a parameter sheet, an
    /// integer sample position under a timeline.
    pub x_bits: u32,
    pub y: f32,
    /// A number in 0..1 that bends the segment to the next point; formula unknown.
    pub shape: f32,
    pub kind: u32,
}

/// `CURV`: an automation curve.
#[derive(Debug, Clone, Default)]
pub struct Curve {
    pub guid: Guid,
    pub owner: Guid,
    pub points: Vec<CurvePoint>,
}

/// `MAP `: a piecewise-linear table of (x, y) pairs.
#[derive(Debug, Clone, Default)]
pub struct Mapping {
    pub guid: Guid,
    pub points: Vec<(f32, f32)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BusKind {
    /// `GBSB`: a group bus; inside an event these are its audio tracks.
    Group,
    /// `MBSB`: a master bus (an event's master track, or the project's).
    Master,
    /// `IBSB`: an event's input into the mixer.
    Input,
    /// `RBSB`: a return bus.
    Return,
}

#[derive(Debug, Clone)]
pub struct Bus {
    pub guid: Guid,
    pub kind: BusKind,
    pub routing: Routing,
    pub volume_db: f32,
    /// Second float of the same block; 0 on 6,521 of 7,727 buses, not decoded.
    pub unknown_f: f32,
    pub unknown_head: [u32; 2],
    pub unknown: Vec<u8>,
    pub properties: Vec<Property>,
    /// Effects listed before the fader (`BEFB` GUIDs).
    pub pre_effects: Vec<Guid>,
    /// Effects listed after it.
    pub effect_chain: Vec<Guid>,
}

/// `MODB`: a modulator (random, envelope, ...). Not decoded beyond its owner.
#[derive(Debug, Clone, Default)]
pub struct Modulator {
    pub raw: Vec<u8>,
}

/// Everything the reader recovers from one bank.
#[derive(Debug, Default)]
pub struct Bank {
    /// From `FMT `: 141, 142 or 146 in the two games.
    pub version: u32,
    pub guid: Guid,
    pub events: Vec<Event>,
    pub timelines: BTreeMap<Guid, Timeline>,
    pub layouts: BTreeMap<Guid, Layout>,
    pub parameters: BTreeMap<Guid, Parameter>,
    pub instruments: BTreeMap<Guid, Instrument>,
    pub waves: BTreeMap<Guid, Wave>,
    pub buses: BTreeMap<Guid, Bus>,
    pub controllers: BTreeMap<Guid, Controller>,
    pub curves: BTreeMap<Guid, Curve>,
    pub mappings: BTreeMap<Guid, Mapping>,
    pub modulators: Vec<Modulator>,
    /// Effects by GUID: the type number from `BEFB`/`SEFB`.
    pub effects: BTreeMap<Guid, u32>,
    /// Spatializer effects (kind 27) by GUID: roll-off type, minimum and maximum distance from the effect's parameter block (`PMEF`).
    pub spatial: BTreeMap<Guid, Spatial>,
    /// Names from a `.bank.guids` file, when one was applied.
    pub names: BTreeMap<Guid, String>,
    /// Chunks that did not match the layout we know: `(chunk id, message)`.
    /// Their content is ignored; nothing is read from them.
    pub problems: Vec<(String, String)>,
    /// Count of chunk types the reader does not interpret at all.
    pub skipped: BTreeMap<String, u32>,
}

/// A spatializer effect's distance settings (`sound-rules` E6-4: pan DSP parameters 11 roll-off type, 12 minimum, 13 maximum).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spatial {
    /// 0 linear-squared, 3 inverse-tapered (FMOD's roll-off numbering).
    pub rolloff: u32,
    pub min: f32,
    pub max: f32,
}

/// Effect type number of the spatializer (the pan DSP) in `BEFB`.
const SPATIALIZER_KIND: u32 = 27;

/// Reads the spatializer settings from a `PMEF` block: a u32 parameter count, then each parameter as a u32 type
/// (3 = data: a u16 length and that many bytes; anything else a 4-byte value) in FMOD's pan DSP order, where
/// parameter 11 is the roll-off type (int) and 12 and 13 the minimum and maximum distance (float).
fn spatial_params(d: &[u8]) -> Option<Spatial> {
    let mut r = R::new(d);
    let count = r.u32().ok()?;
    if count < 14 {
        return None;
    }
    let mut out = Spatial { rolloff: 0, min: 0.0, max: 0.0 };
    for i in 0..14 {
        let ty = r.u32().ok()?;
        if ty == 3 {
            let n = usize::from(r.u16().ok()?);
            r.bytes(n).ok()?;
            continue;
        }
        let v = r.u32().ok()?;
        match i {
            11 => out.rolloff = v,
            12 => out.min = f32::from_bits(v),
            13 => out.max = f32::from_bits(v),
            _ => {}
        }
    }
    (out.max > out.min && out.min >= 0.0).then_some(out)
}

// ---------------------------------------------------------------- parsing

/// Reads a condition block: a u32 byte count, then tokens. Token 0x11 is one
/// parameter range test. Blocks with several tests also hold tokens 0x1002
/// (before each test after the first) and 0x30 (one fewer than the tests,
/// placed like the operators of a postfix expression); we read every test and
/// treat the block as "all must hold", which is not confirmed.
fn conditions(r: &mut R) -> Result<Vec<Condition>> {
    let n = r.u32()? as usize;
    let mut blk = R::new(r.bytes(n)?);
    let mut out = Vec::new();
    while blk.left() > 0 {
        match blk.u32()? {
            0x11 => out.push(Condition { kind: 0x11, parameter: blk.guid()?, flags: blk.u32()?, min: blk.f32()?, max: blk.f32()? }),
            0x1002 | 0x30 => {}
            kind => bail!("condition token {kind:#x} not known"),
        }
    }
    Ok(out)
}

fn routing(r: &mut R) -> Result<Routing> {
    let mut s = r.sized()?;
    let out = Routing { output: s.guid()?, unknown: [s.u32()?, s.u32()?] };
    s.done("routing")?;
    Ok(out)
}

fn event(d: &[u8]) -> Result<Event> {
    let mut r = R::new(d);
    let mut e = Event { guid: r.guid()?, ..Event::default() };
    let zero = r.guid()?;
    e.timeline = r.guid()?;
    e.input_bus = r.guid()?;
    e.master_bus = r.guid()?;
    let cap = r.u32()?;
    e.flags = r.u32()?;
    let head = r.bytes(5)?;
    e.layouts = r.guid_array()?;
    let fixed = r.bytes(16)?;
    e.unknown_len = r.u32()?;
    e.tracks = r.guid_array()?;
    let hashes = r.array()?;
    let tail = r.array()?;
    // Banks of format 132 and 135 end here: no distances.
    if r.left() >= 8 {
        e.min_distance = r.f32()?;
        e.max_distance = r.f32()?;
    }
    let rest = r.rest();
    e.unknown = [&zero.0[..], &cap.to_le_bytes(), head, fixed, &(hashes.len() as u32).to_le_bytes(), &(tail.len() as u32).to_le_bytes(), &rest].concat();
    Ok(e)
}

fn timeline(d: &[u8]) -> Result<Timeline> {
    let mut r = R::new(d);
    let mut t = Timeline { guid: r.guid()?, ..Timeline::default() };
    let mut index = 0u8;
    while r.left() > 0 {
        for mut e in r.array()? {
            match e.left() {
                24 => t.boxes.push(TimelineBox { instrument: e.guid()?, start: e.u32()?, length: e.u32()?, array: index }),
                26 => t.regions.push(Region { guid: e.guid()?, start: e.u32()?, unknown: e.u16()?, length: e.u32()? }),
                _ => t.unknown_elems += 1,
            }
        }
        index = index.saturating_add(1);
    }
    Ok(t)
}

fn transition(d: &[u8]) -> Result<Transition> {
    let mut r = R::new(d);
    Ok(Transition { guid: r.guid()?, region: r.guid()?, destination: [r.u32()?, r.u32()?], conditions: conditions(&mut r)?, unknown: r.rest() })
}

fn layout(d: &[u8]) -> Result<Layout> {
    let mut r = R::new(d);
    Ok(Layout { guid: r.guid()?, parameter: r.guid()?, instruments: r.guid_array()?, controllers: Vec::new(), unknown: r.rest() })
}

fn parameter(d: &[u8]) -> Result<Parameter> {
    let mut r = R::new(d);
    Ok(Parameter { guid: r.guid()?, kind: r.u32()?, flags: r.u32()?, name: r.string()?, min: r.f32()?, max: r.f32()?, default: r.f32()?, unknown: r.rest() })
}

fn instrument_body(d: &[u8]) -> Result<InstrumentBody> {
    let mut r = R::new(d);
    let b = InstrumentBody {
        timeline: r.guid()?,
        volume_db: r.f32()?,
        pitch_semitones: r.f32()?,
        loop_count: r.i32()?,
        loop_flag: r.u32()?,
        unknown_20: r.u32()?,
        chance: r.f32()?,
        unknown_28: r.guid()?,
        autopitch_parameter: r.guid()?,
        autopitch_root: r.f32()?,
        unknown_4c: r.f32()?,
        unknown_50: r.u32()?,
        routing: routing(&mut r)?,
        unknown_6e: r.u32()?,
        unknown_72: r.u32()?,
        unknown_76: r.u32()?,
        autopitch_at_min: r.f32()?,
        conditions: conditions(&mut r)?,
    };
    r.done("INST")?;
    Ok(b)
}

fn property(d: &[u8]) -> Result<Property> {
    let mut r = R::new(d);
    Ok(Property { id: r.u32()?, kind: r.u32()?, mapping: r.guid()?, controllers: r.guid_array()?, unknown: r.rest() })
}

fn curve(d: &[u8]) -> Result<Curve> {
    let mut r = R::new(d);
    let mut c = Curve { guid: r.guid()?, owner: r.guid()?, ..Curve::default() };
    for mut e in r.array()? {
        ensure!(e.left() == 16, "curve point of {} bytes", e.left());
        c.points.push(CurvePoint { x_bits: e.u32()?, y: e.f32()?, shape: e.f32()?, kind: e.u32()? });
    }
    r.done("CURV")?;
    Ok(c)
}

fn bus(kind: BusKind, head: &[u8], body: Option<&[u8]>) -> Result<Bus> {
    let mut r = R::new(head);
    let guid = r.guid()?;
    let routing = routing(&mut r)?;
    r.done("bus head")?;
    let mut b = Bus { guid, kind, routing, volume_db: 0.0, unknown_f: 0.0, unknown_head: [0; 2], unknown: Vec::new(), properties: Vec::new(), pre_effects: Vec::new(), effect_chain: Vec::new() };
    if let Some(body) = body {
        let mut r = R::new(body);
        b.unknown_head = [r.u32()?, r.u32()?];
        b.pre_effects = r.guid_array()?;
        b.effect_chain = r.guid_array()?;
        let mut s = r.sized()?;
        b.volume_db = s.f32()?;
        b.unknown_f = s.f32()?;
        s.done("bus levels")?;
        b.unknown = r.rest();
    }
    Ok(b)
}

impl Bank {
    /// Reads the event data of a bank. Fails only when the file is not a
    /// well-formed bank at the container level; a chunk whose content does not
    /// match the known layout is recorded in [`Bank::problems`] and skipped.
    pub fn parse(b: &[u8]) -> Result<Bank> {
        let list = chunks(b)?;
        let mut bank = Bank::default();
        // The index of each list's first child, to pair a head chunk with its siblings.
        let mut i = 0;
        // Owner of the PRPS / CTRO / TRNS lists being walked: the GUID at the start of the enclosing list's head chunk.
        let mut owner_at: Vec<Option<Guid>> = vec![None; MAX_DEPTH + 1];
        let mut last_timeline: Option<Guid> = None;
        let mut last_layout: Option<Guid> = None;
        let mut pending_bus: Option<(BusKind, Vec<u8>)> = None;
        let mut pending_inst: Option<(Guid, InstrumentKind)> = None;
        let mut pending_multi: Option<Guid> = None;
        let mut pending_fx: Option<(Guid, u32)> = None;
        while i < list.len() {
            let c = &list[i];
            i += 1;
            if c.list {
                owner_at[c.depth + 1] = None;
                continue;
            }
            let d = &b[c.data.clone()];
            let id = &c.id;
            let note = |bank: &mut Bank, e: anyhow::Error| bank.problems.push((String::from_utf8_lossy(id).into_owned(), format!("{e:#}")));
            let lead = (d.len() >= 16).then(|| Guid(d[..16].try_into().unwrap()));
            match id {
                b"FMT " if c.depth == 0 => bank.version = R::new(d).u32().unwrap_or(0),
                b"BNKI" => bank.guid = lead.unwrap_or_default(),
                b"EVTB" => match event(d) {
                    Ok(e) => bank.events.push(e),
                    Err(e) => {
                        // Keep the event so it is counted, with what the fixed head gives.
                        let mut r = R::new(d);
                        let mut ev = Event::default();
                        if let (Ok(g), Ok(_), Ok(t), Ok(ib), Ok(mb)) = (r.guid(), r.guid(), r.guid(), r.guid(), r.guid()) {
                            ev = Event { guid: g, timeline: t, input_bus: ib, master_bus: mb, ..Event::default() };
                        }
                        ev.unknown = d.to_vec();
                        bank.events.push(ev);
                        note(&mut bank, e);
                    }
                },
                b"TLNB" => match timeline(d) {
                    Ok(t) => {
                        last_timeline = Some(t.guid);
                        last_layout = None;
                        owner_at[c.depth] = Some(t.guid);
                        bank.timelines.insert(t.guid, t);
                    }
                    Err(e) => {
                        last_timeline = None;
                        note(&mut bank, e)
                    }
                },
                b"TRNB" => match transition(d) {
                    Ok(t) => {
                        if let Some(tl) = last_timeline.and_then(|g| bank.timelines.get_mut(&g)) {
                            tl.transitions.push(t);
                        }
                    }
                    Err(e) => note(&mut bank, e),
                },
                b"PMLB" => match layout(d) {
                    Ok(l) => {
                        last_layout = Some(l.guid);
                        last_timeline = None;
                        bank.layouts.insert(l.guid, l);
                    }
                    Err(e) => {
                        last_layout = None;
                        note(&mut bank, e)
                    }
                },
                b"CTRO" => match R::new(d).guid_array() {
                    Ok(v) => {
                        if let Some(l) = last_layout.and_then(|g| bank.layouts.get_mut(&g)) {
                            l.controllers = v;
                        } else if let Some(t) = last_timeline.and_then(|g| bank.timelines.get_mut(&g)) {
                            t.controllers = v;
                        }
                    }
                    Err(e) => note(&mut bank, e),
                },
                b"PRMB" => match parameter(d) {
                    Ok(p) => {
                        owner_at[c.depth] = Some(p.guid);
                        bank.parameters.insert(p.guid, p);
                    }
                    Err(e) => note(&mut bank, e),
                },
                b"CTRL" => {
                    let mut r = R::new(d);
                    match (|| -> Result<Controller> {
                        let c = Controller { guid: r.guid()?, target: r.guid()?, curve: r.guid()?, property: r.u32()? };
                        r.done("CTRL")?;
                        Ok(c)
                    })() {
                        Ok(c) => {
                            bank.controllers.insert(c.guid, c);
                        }
                        Err(e) => note(&mut bank, e),
                    }
                }
                b"CURV" => match curve(d) {
                    Ok(c) => {
                        bank.curves.insert(c.guid, c);
                    }
                    Err(e) => note(&mut bank, e),
                },
                b"MAP " => {
                    let mut r = R::new(d);
                    match (|| -> Result<Mapping> {
                        let mut m = Mapping { guid: r.guid()?, points: Vec::new() };
                        for mut e in r.array()? {
                            ensure!(e.left() == 8, "mapping point of {} bytes", e.left());
                            m.points.push((e.f32()?, e.f32()?));
                        }
                        r.done("MAP")?;
                        Ok(m)
                    })() {
                        Ok(m) => {
                            bank.mappings.insert(m.guid, m);
                        }
                        Err(e) => note(&mut bank, e),
                    }
                }
                b"WAV " => {
                    let mut r = R::new(d);
                    match (|| -> Result<Wave> {
                        let guid = r.guid()?;
                        let mut s = r.sized()?;
                        let w = Wave { guid, unknown: [s.u32()?, 0], sample: s.u32()? };
                        let w = Wave { unknown: [w.unknown[0], s.u32()?], ..w };
                        s.done("WAV block")?;
                        r.done("WAV")?;
                        Ok(w)
                    })() {
                        Ok(w) => {
                            bank.waves.insert(w.guid, w);
                        }
                        Err(e) => note(&mut bank, e),
                    }
                }
                b"WAIB" => {
                    let mut r = R::new(d);
                    match (|| -> Result<(Guid, Guid)> {
                        let v = (r.guid()?, r.guid()?);
                        r.done("WAIB")?;
                        Ok(v)
                    })() {
                        Ok((g, wave)) => {
                            owner_at[c.depth] = Some(g);
                            pending_inst = Some((g, InstrumentKind::Wave { wave }));
                        }
                        Err(e) => note(&mut bank, e),
                    }
                }
                b"MUIB" => {
                    if let Some(g) = lead.filter(|_| d.len() == 16) {
                        owner_at[c.depth] = Some(g);
                        pending_multi = Some(g);
                        pending_inst = Some((g, InstrumentKind::Multi { mode: 0, entries: Vec::new() }));
                    } else {
                        note(&mut bank, anyhow!("MUIB of {} bytes", d.len()));
                    }
                }
                b"PLST" => {
                    let mut r = R::new(d);
                    let parsed = (|| -> Result<(u32, Vec<(Guid, f32)>)> {
                        let mode = r.u32()?;
                        let _one = r.u32()?;
                        let mut v = Vec::new();
                        for mut e in r.array()? {
                            ensure!(e.left() == 20, "playlist entry of {} bytes", e.left());
                            v.push((e.guid()?, e.f32()?));
                        }
                        r.done("PLST")?;
                        Ok((mode, v))
                    })();
                    match (parsed, &mut pending_inst) {
                        (Ok((m, v)), Some((g, InstrumentKind::Multi { mode, entries }))) if Some(*g) == pending_multi => {
                            *mode = m;
                            *entries = v;
                        }
                        (Ok(_), _) => {}
                        (Err(e), _) => note(&mut bank, e),
                    }
                }
                b"CMDB" => {
                    let mut r = R::new(d);
                    match (|| -> Result<(Guid, u32, Guid)> {
                        let v = (r.guid()?, r.u32()?, r.guid()?);
                        r.u32()?;
                        r.done("CMDB")?;
                        Ok(v)
                    })() {
                        Ok((g, kind, target)) => {
                            owner_at[c.depth] = Some(g);
                            pending_inst = Some((g, InstrumentKind::Command { kind, target }));
                        }
                        Err(e) => note(&mut bank, e),
                    }
                }
                b"EVIB" | b"SLNB" | b"SPIB" => {
                    if let Some(g) = lead {
                        owner_at[c.depth] = Some(g);
                        let raw = d[16..].to_vec();
                        pending_inst = Some((
                            g,
                            match id {
                                b"EVIB" => InstrumentKind::Event { raw },
                                b"SLNB" => InstrumentKind::Silence { raw },
                                _ => InstrumentKind::Other { chunk: *id, raw },
                            },
                        ));
                    }
                }
                b"INST" => match (instrument_body(d), pending_inst.take()) {
                    (Ok(body), Some((guid, kind))) => {
                        bank.instruments.insert(guid, Instrument { guid, kind, body, properties: Vec::new() });
                    }
                    (Err(e), Some((guid, kind))) => {
                        // Known to exist, body unreadable: keep it so events that use it are marked.
                        bank.instruments.insert(guid, Instrument { guid, kind: InstrumentKind::Other { chunk: *b"INST", raw: Vec::new() }, body: InstrumentBody::default(), properties: Vec::new() });
                        let _ = kind;
                        note(&mut bank, e);
                    }
                    (_, None) => note(&mut bank, anyhow!("INST with no instrument head before it")),
                },
                b"GBSB" | b"MBSB" | b"IBSB" | b"RBSB" => {
                    let kind = match id {
                        b"GBSB" => BusKind::Group,
                        b"MBSB" => BusKind::Master,
                        b"IBSB" => BusKind::Input,
                        _ => BusKind::Return,
                    };
                    owner_at[c.depth] = lead;
                    pending_bus = Some((kind, d.to_vec()));
                }
                b"BUS " => match pending_bus.take() {
                    Some((kind, head)) => match bus(kind, &head, Some(d)).or_else(|e| {
                        note(&mut bank, e);
                        bus(kind, &head, None)
                    }) {
                        Ok(bu) => {
                            bank.buses.insert(bu.guid, bu);
                        }
                        Err(e) => note(&mut bank, e),
                    },
                    None => note(&mut bank, anyhow!("BUS with no bus head before it")),
                },
                b"PROP" => match property(d) {
                    Ok(p) => {
                        // PRPS sits one level below its owner's head chunk.
                        let owner = c.depth.checked_sub(1).and_then(|dp| owner_at[dp]);
                        if let Some(g) = owner {
                            if let Some(ins) = bank.instruments.get_mut(&g) {
                                ins.properties.push(p);
                            } else if let Some(bu) = bank.buses.get_mut(&g) {
                                bu.properties.push(p);
                            }
                        }
                    }
                    Err(e) => note(&mut bank, e),
                },
                b"BEFB" | b"SEFB" => {
                    // An effect head: its GUID and a type number. Its parameter block (PMEF) is not decoded.
                    let mut r = R::new(d);
                    if let (Ok(g), Ok(kind)) = (r.guid(), r.u32()) {
                        bank.effects.insert(g, kind);
                        pending_fx = Some((g, kind));
                    }
                }
                b"PMEF" => {
                    // The parameter block of the effect head just before it; only the spatializer (kind 27) is read.
                    if let Some((g, SPATIALIZER_KIND)) = pending_fx.take()
                        && let Some(sp) = spatial_params(d)
                    {
                        bank.spatial.insert(g, sp);
                    }
                }
                b"MODB" => bank.modulators.push(Modulator { raw: d.to_vec() }),
                b"LCNT" => {}
                _ => *bank.skipped.entry(c.name()).or_default() += 1,
            }
        }
        Ok(bank)
    }

    /// The spatializer settings on an event's master track (or, failing that, its group tracks), when it has one.
    pub fn spatializer(&self, e: &Event) -> Option<Spatial> {
        [&e.master_bus].into_iter().chain(&e.tracks).filter_map(|g| self.buses.get(g)).flat_map(|b| b.pre_effects.iter().chain(&b.effect_chain)).find_map(|fx| self.spatial.get(fx).copied())
    }

    /// Takes names from the text of a `.bank.guids` file: `{guid} event:/path` per line.
    pub fn apply_guids(&mut self, text: &str) {
        for line in text.lines() {
            if let Some((g, name)) = line.trim().split_once(' ')
                && let Some(g) = Guid::parse(g)
            {
                self.names.insert(g, name.trim().to_string());
            }
        }
    }

    pub fn name(&self, g: &Guid) -> String {
        self.names.get(g).cloned().unwrap_or_else(|| g.to_string())
    }

    /// The event with this path (`event:/engine/engine` or just `engine/engine`), after [`Bank::apply_guids`].
    pub fn event_by_path(&self, path: &str) -> Option<&Event> {
        let want = path.trim_start_matches("event:/");
        self.events.iter().find(|e| self.names.get(&e.guid).is_some_and(|n| n.strip_prefix("event:/") == Some(want)))
    }

    /// Every instrument an event can start: those on its timeline and its
    /// parameter sheets, and the playlist entries of multi instruments below them.
    pub fn event_instruments(&self, e: &Event) -> Vec<Guid> {
        let mut out: Vec<Guid> = Vec::new();
        if let Some(t) = self.timelines.get(&e.timeline) {
            out.extend(t.boxes.iter().map(|b| b.instrument));
        }
        for l in &e.layouts {
            if let Some(l) = self.layouts.get(l) {
                out.extend(l.instruments.iter().copied());
            }
        }
        let mut i = 0;
        while i < out.len() && out.len() < 100_000 {
            if let Some(Instrument { kind: InstrumentKind::Multi { entries, .. }, .. }) = self.instruments.get(&out[i]) {
                for (g, _) in entries {
                    if !out.contains(g) {
                        out.push(*g);
                    }
                }
            }
            i += 1;
        }
        out
    }

    /// The FSB5 sample index an instrument plays, for a wave instrument.
    pub fn sample_of(&self, instrument: &Guid) -> Option<u32> {
        match &self.instruments.get(instrument)?.kind {
            InstrumentKind::Wave { wave } => self.waves.get(wave).map(|w| w.sample),
            _ => None,
        }
    }

    /// Finds a mixer bus by exact GUID string or `.bank.guids` path (`bus:/outside/...`).
    pub fn bus_by_name(&self, name: &str) -> Option<&Bus> {
        let want = name.trim_start_matches("bus:");
        self.buses.values().find(|b| {
            self.names
                .get(&b.guid)
                .is_some_and(|n| n == name || n.trim_start_matches("bus:") == want)
        })
    }

    /// Walks `routing.output` up to the root bus, summing `volume_db` along the chain.
    /// Returns `None` if `bus_name` is absent; stops cleanly on cycles or missing parents.
    pub fn bus_chain_db(&self, bus_name: &str) -> Option<f32> {
        let mut cur = self.bus_by_name(bus_name)?;
        let mut sum = cur.volume_db;
        for _ in 0..32 {
            let parent = cur.routing.output;
            if parent.is_zero() {
                break;
            }
            let Some(next) = self.buses.get(&parent) else { break };
            if next.guid == cur.guid {
                break;
            }
            sum += next.volume_db;
            cur = next;
        }
        Some(sum)
    }

    /// Lists every named mixer bus with `(path, volume_db, parent_path)` for inspection.
    pub fn bus_gains(&self) -> Vec<(String, f32, Option<String>)> {
        let mut out: Vec<(String, f32, Option<String>)> = self
            .buses
            .values()
            .map(|b| {
                let name = self.name(&b.guid);
                let parent = (!b.routing.output.is_zero()).then(|| self.name(&b.routing.output));
                (name, b.volume_db, parent)
            })
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }
}

// ---------------------------------------------------------------- curves

/// Evaluates a curve at `x`: flat before the first point and after the last,
/// straight lines between points. The per-point `shape` is not applied (its
/// formula is unknown), so bent segments are approximated by straight ones.
pub fn eval_curve(c: &Curve, x: f32, x_is_samples: bool) -> f32 {
    let px = |p: &CurvePoint| if x_is_samples { p.x_bits as f32 } else { f32::from_bits(p.x_bits) };
    let Some(first) = c.points.first() else { return 0.0 };
    if x <= px(first) {
        return first.y;
    }
    for w in c.points.windows(2) {
        let (a, b) = (px(&w[0]), px(&w[1]));
        if x <= b {
            return if b > a { w[0].y + (w[1].y - w[0].y) * (x - a) / (b - a) } else { w[1].y };
        }
    }
    c.points.last().unwrap().y
}

/// Auto-pitch factor of an instrument at parameter value `v`: a straight line
/// through `(parameter minimum, at_min)` and `(root, 1)`.
pub fn autopitch(body: &InstrumentBody, parameter_min: f32, v: f32) -> f32 {
    let span = body.autopitch_root - parameter_min;
    if body.autopitch_parameter.is_zero() || span.abs() < 1e-9 {
        return 1.0;
    }
    body.autopitch_at_min + (1.0 - body.autopitch_at_min) * (v - parameter_min) / span
}

pub fn db_to_gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

// ---------------------------------------------------------------- coverage

/// How much of each event the reader and `fev_play` can reproduce.
#[derive(Default, Debug)]
pub struct Coverage {
    pub events: u64,
    /// Every instrument resolves to samples and nothing undecoded acts on the event's own sound.
    pub full: u64,
    /// The samples and their triggering are known, but something undecoded also shapes the sound.
    pub partly: u64,
    /// The reader cannot tell which samples the event plays.
    pub none: u64,
    /// What stood in the way, counted once per event per reason.
    pub reasons: BTreeMap<String, u64>,
}

impl Coverage {
    pub fn add(&mut self, o: &Coverage) {
        self.events += o.events;
        self.full += o.full;
        self.partly += o.partly;
        self.none += o.none;
        for (k, v) in &o.reasons {
            *self.reasons.entry(k.clone()).or_default() += v;
        }
    }
}

impl Bank {
    /// Reasons an event is not fully playable: `(blocks, softens)`. `blocks`
    /// mean the sample set or its triggering is unknown; `softens` mean the
    /// samples are right but some shaping is missing.
    pub fn event_gaps(&self, e: &Event) -> (Vec<String>, Vec<String>) {
        let mut blocks = Vec::new();
        let mut softens = Vec::new();
        let add = |v: &mut Vec<String>, s: &str| {
            if !v.iter().any(|x| x == s) {
                v.push(s.to_string());
            }
        };
        if e.tracks.is_empty() && e.layouts.is_empty() && e.min_distance == 0.0 && e.max_distance == 0.0 && e.unknown.len() > 200 {
            add(&mut blocks, "event block (EVTB) does not match the known layout");
        }
        let Some(tl) = self.timelines.get(&e.timeline) else {
            add(&mut blocks, "timeline missing or unreadable");
            return (blocks, softens);
        };
        if tl.unknown_elems > 0 {
            add(&mut softens, "timeline entries of an unknown kind");
        }
        if !tl.transitions.is_empty() {
            add(&mut softens, "timeline transitions (decoded, rules for following them unconfirmed)");
        }
        let all = self.event_instruments(e);
        if all.is_empty() {
            add(&mut blocks, "no instruments found (snapshot or empty event)");
        }
        let mut sounding = 0;
        for g in &all {
            let Some(ins) = self.instruments.get(g) else {
                add(&mut blocks, "instrument referenced but not in the bank");
                continue;
            };
            match &ins.kind {
                InstrumentKind::Wave { wave } => match self.waves.get(wave) {
                    Some(_) => sounding += 1,
                    None => add(&mut blocks, "wave instrument without a sample entry"),
                },
                InstrumentKind::Multi { entries, mode } => {
                    if entries.is_empty() {
                        add(&mut blocks, "multi instrument with an empty or unreadable playlist");
                    }
                    if *mode != 0 && *mode != 1 && *mode != 2 {
                        add(&mut softens, "playlist mode not seen often enough to decode");
                    }
                }
                InstrumentKind::Command { .. } => {}
                InstrumentKind::Silence { .. } => {}
                InstrumentKind::Event { .. } => add(&mut blocks, "event instrument (plays another event; link not decoded)"),
                InstrumentKind::Other { chunk, .. } => add(&mut blocks, &format!("instrument kind {} not decoded", String::from_utf8_lossy(chunk).trim())),
            }
            for p in &ins.properties {
                if !matches!(p.id, 0 | 1 | 4) {
                    add(&mut softens, "automation of an instrument property other than volume, pitch or crossfade");
                }
            }
            if ins.body.conditions.len() > 1 {
                add(&mut softens, "instrument with several conditions (read; how they combine is unconfirmed)");
            }
            if !ins.body.unknown_28.is_zero() || ins.body.unknown_20 != 0 {
                add(&mut softens, "instrument fields of unknown meaning are set");
            }
            if ins.body.chance != 100.0 {
                add(&mut softens, "trigger chance below 100 (read, not applied)");
            }
        }
        if sounding == 0 && blocks.is_empty() {
            add(&mut blocks, "no wave instrument reachable");
        }
        // Modulators name their owner inside an undecoded block: search the raw bytes.
        let mine: Vec<Guid> = all.iter().copied().chain(e.tracks.iter().copied()).chain([e.master_bus, e.guid]).collect();
        if self.modulators.iter().any(|m| mine.iter().any(|g| m.raw.windows(16).any(|w| w == g.0))) {
            add(&mut softens, "modulators (random, envelope) not decoded");
        }
        for g in e.tracks.iter().chain([&e.master_bus]) {
            if let Some(bu) = self.buses.get(g) {
                for fx in bu.pre_effects.iter().chain(&bu.effect_chain) {
                    match self.effects.get(fx) {
                        Some(&EFFECT_SPATIALIZER) => {}
                        Some(&EFFECT_THREE_EQ) => add(&mut softens, "three-band EQ on the event (decoded as a kind, not applied)"),
                        Some(k) => add(&mut softens, &format!("effect kind {k} on the event's tracks not decoded")),
                        None => add(&mut softens, "effect on the event's tracks not found in the bank"),
                    }
                }
                if bu.properties.iter().any(|p| !matches!(p.id, 0 | 1)) {
                    add(&mut softens, "automation of a track property other than volume or pitch");
                }
            }
        }
        (blocks, softens)
    }

    pub fn coverage(&self) -> Coverage {
        let mut c = Coverage::default();
        for e in &self.events {
            c.events += 1;
            let (blocks, softens) = self.event_gaps(e);
            if !blocks.is_empty() {
                c.none += 1;
            } else if !softens.is_empty() {
                c.partly += 1;
            } else {
                c.full += 1;
            }
            for r in blocks.iter().map(|s| format!("blocks: {s}")).chain(softens.iter().map(|s| format!("softens: {s}"))) {
                *c.reasons.entry(r).or_default() += 1;
            }
        }
        c
    }

    /// A text listing of everything recovered, for `bank_dump --events`.
    pub fn describe(&self, sample_names: &[String]) -> String {
        let mut s = String::new();
        let _ = writeln!(s, "format version {}, bank {}, {} events, {} instruments, {} waves, {} parameters, {} curves", self.version, self.name(&self.guid), self.events.len(), self.instruments.len(), self.waves.len(), self.parameters.len(), self.curves.len());
        for p in self.parameters.values() {
            let _ = writeln!(s, "parameter {:28} kind {:2} flags {} range {}..{} default {}  ({})", p.name, p.kind, p.flags, p.min, p.max, p.default, self.name(&p.guid));
        }
        let sample = |g: &Guid| -> String {
            match self.sample_of(g) {
                Some(i) => format!("sample {i} {}", sample_names.get(i as usize).map(String::as_str).unwrap_or("?")),
                None => String::new(),
            }
        };
        let pname = |g: &Guid| self.parameters.get(g).map(|p| p.name.clone()).unwrap_or_else(|| g.to_string());
        for e in &self.events {
            let (blocks, softens) = self.event_gaps(e);
            let _ = writeln!(s, "\nevent {}  distance {}..{}  flags {:#x}  tracks {}  [{}]", self.name(&e.guid), e.min_distance, e.max_distance, e.flags, e.tracks.len(), if !blocks.is_empty() { "not playable" } else if !softens.is_empty() { "partly" } else { "full" });
            for r in blocks.iter().chain(&softens) {
                let _ = writeln!(s, "  gap: {r}");
            }
            let ctrl = |s: &mut String, list: &[Guid], samples: bool| {
                for g in list {
                    let Some(c) = self.controllers.get(g) else { continue };
                    let what = if self.instruments.contains_key(&c.target) {
                        format!("instrument {}", sample(&c.target))
                    } else if let Some(b) = self.buses.get(&c.target) {
                        format!("{:?} bus {}", b.kind, self.name(&c.target))
                    } else {
                        format!("target {}", c.target)
                    };
                    let pts: Vec<String> = self.curves.get(&c.curve).map(|cv| cv.points.iter().map(|p| format!("({}, {}; shape {} kind {})", if samples { p.x_bits as f32 } else { f32::from_bits(p.x_bits) }, p.y, p.shape, p.kind)).collect()).unwrap_or_default();
                    let _ = writeln!(s, "      curve on property {} of {what}: {}", c.property, pts.join(" "));
                }
            };
            let inst = |s: &mut String, g: &Guid, indent: &str| {
                let Some(i) = self.instruments.get(g) else {
                    let _ = writeln!(s, "{indent}instrument {g} missing");
                    return;
                };
                let b = &i.body;
                let kind = match &i.kind {
                    InstrumentKind::Wave { .. } => format!("wave {}", sample(g)),
                    InstrumentKind::Multi { mode, entries } => format!("multi mode {mode}: {}", entries.iter().map(|(g, w)| format!("{} (weight {w})", sample(g))).collect::<Vec<_>>().join(", ")),
                    InstrumentKind::Command { kind, target } => format!("command {kind} on {}", self.name(target)),
                    InstrumentKind::Event { .. } => "event instrument".into(),
                    InstrumentKind::Silence { .. } => "silence".into(),
                    InstrumentKind::Other { chunk, .. } => format!("undecoded {}", String::from_utf8_lossy(chunk)),
                };
                let _ = write!(s, "{indent}{kind}  vol {} dB pitch {} st loop {}/{}", b.volume_db, b.pitch_semitones, b.loop_count, b.loop_flag);
                if !b.autopitch_parameter.is_zero() {
                    let _ = write!(s, "  autopitch {} root {} at-min {}", pname(&b.autopitch_parameter), b.autopitch_root, b.autopitch_at_min);
                }
                for c in &b.conditions {
                    let _ = write!(s, "  when {} in {}..{} (flags {:#x})", pname(&c.parameter), c.min, c.max, c.flags);
                }
                let _ = writeln!(s, "  -> track {}", e.tracks.iter().position(|t| *t == b.routing.output).map(|i| i.to_string()).unwrap_or_else(|| "?".into()));
            };
            if let Some(t) = self.timelines.get(&e.timeline) {
                for b in &t.boxes {
                    let _ = writeln!(s, "  timeline {}..{} (array {}):", b.start, b.start + b.length, b.array);
                    inst(&mut s, &b.instrument, "    ");
                }
                for r in &t.regions {
                    let _ = writeln!(s, "  region {}..{} (unknown {})", r.start, r.start + r.length, r.unknown);
                }
                for tr in &t.transitions {
                    let _ = writeln!(s, "  transition to {:?} when {}", tr.destination, tr.conditions.iter().map(|c| format!("{} in {}..{} (flags {:#x})", pname(&c.parameter), c.min, c.max, c.flags)).collect::<Vec<_>>().join(" and "));
                }
                ctrl(&mut s, &t.controllers, true);
            }
            for l in &e.layouts {
                let Some(l) = self.layouts.get(l) else { continue };
                let _ = writeln!(s, "  sheet on {}:", pname(&l.parameter));
                for g in &l.instruments {
                    inst(&mut s, g, "    ");
                }
                ctrl(&mut s, &l.controllers, false);
            }
            for (i, t) in e.tracks.iter().enumerate() {
                if let Some(b) = self.buses.get(t) {
                    let _ = writeln!(s, "  track {i}: vol {} dB, {} effects, {} automated properties", b.volume_db, b.pre_effects.len() + b.effect_chain.len(), b.properties.len());
                }
            }
            if let Some(b) = self.buses.get(&e.master_bus) {
                let _ = writeln!(s, "  master track: vol {} dB, {} effects", b.volume_db, b.pre_effects.len() + b.effect_chain.len());
            }
            if let Some(b) = self.buses.get(&e.input_bus) {
                let _ = writeln!(s, "  routed to {}", self.name(&b.routing.output));
            }
        }
        if !self.problems.is_empty() {
            let _ = writeln!(s, "\n{} chunks did not match the known layout:", self.problems.len());
            for (id, m) in self.problems.iter().take(20) {
                let _ = writeln!(s, "  {id}: {m}");
            }
        }
        s
    }
}

/// Fails with the bank's first layout problem, for callers that need every chunk understood.
pub fn require_clean(bank: &Bank) -> Result<()> {
    if let Some((id, m)) = bank.problems.first() {
        bail!("{id}: {m} ({} problems)", bank.problems.len());
    }
    Ok(())
}

/// Effect type number (`BEFB`) that sits on the master track of 3D events and
/// whose parameter block holds the event's min and max distance: the 3D panner.
pub const EFFECT_SPATIALIZER: u32 = 27;
/// Effect type number whose parameter block holds 400 and 4000 (the documented
/// default crossovers of FMOD's three-band EQ) and whose properties 1000 to
/// 1002 are automated in dB.
pub const EFFECT_THREE_EQ: u32 = 28;

/// Auto-pitch factor at parameter value `v`, from the stored root and the
/// stored "at minimum" number. Which reading of those two numbers is right
/// was tested against the samples (format doc, "Auto-pitch").
pub fn autopitch_factor(root: f32, at_min: f32, parameter_min: f32, v: f32) -> f32 {
    let span = root - parameter_min;
    if span.abs() < 1e-9 { 1.0 } else { at_min + (1.0 - at_min) * (v - parameter_min) / span }
}

#[cfg(test)]
mod spatial_tests {
    use super::*;

    /// A spatializer parameter block as `spatial_params` reads it: a count, then each parameter as a type and a value, the data
    /// parameter (type 3) with a u16 length first.
    fn block(rolloff: u32, min: f32, max: f32) -> Vec<u8> {
        let mut b = 24u32.to_le_bytes().to_vec();
        for i in 0..24u32 {
            match i {
                10 => {
                    b.extend(3u32.to_le_bytes());
                    b.extend(0u16.to_le_bytes());
                }
                11 => {
                    b.extend(1u32.to_le_bytes());
                    b.extend(rolloff.to_le_bytes());
                }
                12 | 13 => {
                    b.extend(0u32.to_le_bytes());
                    b.extend((if i == 12 { min } else { max }).to_le_bytes());
                }
                _ => {
                    b.extend(0u32.to_le_bytes());
                    b.extend(0u32.to_le_bytes());
                }
            }
        }
        b
    }

    #[test]
    fn the_spatializer_block_gives_the_rolloff_type_and_distances() {
        let sp = spatial_params(&block(3, 4.0, 55.0)).expect("read");
        assert_eq!(sp, Spatial { rolloff: 3, min: 4.0, max: 55.0 });
        assert_eq!(spatial_params(&block(0, 1.0, 20.0)).map(|s| s.rolloff), Some(0));
        assert_eq!(spatial_params(&block(3, 4.0, 55.0)[..40]), None);
        assert_eq!(spatial_params(&[]), None);
    }
}
