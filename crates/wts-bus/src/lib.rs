//! The engine's data bus. It is three things at once:
//!
//! - the **telemetry API**: exact values read from simulation state at the
//!   fixed tick, with tick numbers and sim time, never display values;
//! - the **one source** behind the MCP server (`wts-mcp`), the CLI
//!   (`wts-bus`), the local socket API and mods;
//! - the **mod hook surface**: a mod reads the same channels, can take a
//!   channel over, and changes the game through the same command queue the
//!   engine's own input uses.
//!
//! # Channels
//!
//! A channel has a name, a schema version, a kind and one record type. The
//! record is a plain `repr(C)` struct declared with [`bus_record!`]; its
//! schema (field names, types, array lengths, units, offsets) is registered
//! with the channel, so any client can decode it without the Rust type.
//! Bump the version when a field changes meaning or layout.
//!
//! ```
//! use wts_bus::{Bus, ChannelDesc, FrameStats, Stamp};
//! let bus = Bus::new();
//! let mut frames = bus.register::<FrameStats>(ChannelDesc::state("frame_stats", 1)).unwrap();
//! frames.publish(Stamp { tick: 1, time_ns: 16_666_666 }, &FrameStats { frame: 1, cpu_frame_ns: 2_100_000, gpu_frame_ns: 3_400_000 }).unwrap();
//! let reader = bus.reader::<FrameStats>("frame_stats").unwrap();
//! assert_eq!(reader.latest().unwrap().value.frame, 1);
//! ```
//!
//! **Writing.** A system registers its channel once at start-up and keeps the
//! [`Publisher`]. [`Publisher::publish`] is wait-free: a fixed number of
//! atomic stores, no lock, no allocation, no system call. It is cheaper than
//! a trace zone, so it carries none; the zones are on the reader side
//! (`bus.session.pump`, `bus.session.request`) and on `bus.commands.apply`.
//!
//! **Reading.** [`Reader::latest`] returns a consistent copy of the newest
//! value from any thread. [`Reader::read`] returns one publish from the
//! bounded history ring by its index, or says it has been overwritten.
//! Readers never block the writer and the writer never waits for a reader.
//!
//! **Kinds.** [`Kind::State`] is published once per tick; subscribers may
//! sample every Nth tick. [`Kind::Event`] carries discrete events, any number
//! per tick; every reader gets every event in order as long as it stays
//! within the ring size, and is told exactly how many it lost if it does not.
//!
//! # Determinism
//!
//! Stamps are the sim tick and the sim time in integer nanoseconds. Nothing
//! on the bus reads a wall clock. Each channel has one writer, so the order
//! of its values is the order the simulation produced them, whatever the
//! thread timing. Commands are applied in a fixed order (below). This is
//! what multiplayer needs later: the same inputs give the same channel
//! contents on every machine.
//!
//! # Hooks for mods
//!
//! No script or plugin loader exists yet. What exists is the surface it will
//! use, and the engine's own systems use it too.
//!
//! **Extend.** A mod registers its own channels and command types, exactly
//! as a system does. They show up in `list` with the mod as provider.
//!
//! **Replace.** Each channel has exactly one provider, named in its
//! description. A channel registered with [`ChannelDesc::replaceable`] can be
//! taken over: [`Bus::take_over`] makes the caller the provider, hands it a
//! new [`Publisher`], and retires the old one (its next `publish` returns
//! [`BusError::Replaced`], which tells the engine system to stop computing
//! that output). Readers, subscribers and history are untouched; the publish
//! index continues. A system that wants to be replaceable computes its
//! output only while `publish` succeeds, and reads its own inputs from other
//! channels, so a mod provider can stand in for it completely. Take-overs
//! happen at a tick boundary (from a command handler), so each tick has one
//! value from one provider and every peer switches on the same tick.
//!
//! **Commands.** Nothing outside a system writes its state directly. A
//! caller sends a [`Command`] through a [`CommandSender`]; the simulation
//! thread calls [`CommandDrain::apply`] at the tick boundary and gets the due
//! commands sorted by `(at_tick, source, seq)`: the tick they are meant for,
//! the sender's source id, the sender's own counter. Arrival order and thread
//! order play no part. A command stamped for a later tick waits; `at_tick`
//! 0 means "next boundary", which is right for a local player and wrong for
//! multiplayer, where the netcode will stamp the tick. Command types are
//! records with schemas, registered by name, and listed by the API.
//! The local API is read-only at this milestone: commands cannot be sent
//! over the socket yet.
//!
//! # Local API
//!
//! [`Server::start`] opens a TCP port on 127.0.0.1 (default 48620) and the
//! named pipe `\\.\pipe\wts-bus`, each on its own thread, with one thread per
//! connection. The protocol is one JSON object per line.
//!
//! | Request | Response |
//! |---|---|
//! | `{"op":"list"}` | `{"ok":true,"channels":[{name,version,kind,provider,replaceable,history,published,size,fields:[{name,type,count,unit}]}],"commands":[...]}` |
//! | `{"op":"get","channel":"camera"}` | `{"ok":true,"channel":"camera","sample":{"seq":..,"tick":..,"time_ns":..,"v":{...}}}` (`null` before the first publish) |
//! | `{"op":"history","channel":"camera","count":32}` | `{"ok":true,"channel":"camera","samples":[...]}`, oldest first |
//! | `{"op":"subscribe","channel":"camera","every":1}` | `{"ok":true,"subscribed":"camera","every":1,"next_seq":N}`, then one line per sample: `{"ch":"camera","seq":..,"tick":..,"time_ns":..,"v":{...}}` |
//! | `{"op":"unsubscribe","channel":"camera"}` | `{"ok":true,"unsubscribed":"camera"}` |
//!
//! Any request may carry an `"id"`, echoed in its response, and `"hex":true`.
//! A failed request answers `{"ok":false,"error":"..."}`. Responses start
//! with `{"ok":`, stream lines with `{"ch":`. `every: N` delivers the ticks
//! divisible by N. A subscriber that falls a whole ring behind gets
//! `{"ch":..,"lost":K,"next_seq":M}` in place of the lost samples, never a
//! silent gap. Order is guaranteed within a channel, not across channels.
//!
//! **Exact numbers.** Floats are written as the shortest decimal that parses
//! back to the same bits (parse `f32` fields as f32). Non-finite floats are
//! the strings `"NaN"`, `"inf"`, `"-inf"`. With `"hex":true` every float is
//! its IEEE-754 bits instead: `"0x400921fb54442d18"` (f64) or `"0x40490fdb"`
//! (f32), which also keeps NaN payloads. Integers are written in full;
//! `u64`/`i64` values can exceed 2^53, so read them as integers.
//!
//! Latency: a session wakes when the engine calls [`Bus::end_tick`], and
//! otherwise polls on a 1 ms timer (coarser when the OS timer is).

mod bus;
pub mod client;
mod command;
pub mod fake;
pub mod json;
mod schema;
mod server;

pub use bus::{Bus, BusError, ChannelDesc, ChannelRef, Kind, Publisher, ReadMiss, Reader, Sample, Stamp};
pub use client::{Client, Endpoint};
pub use command::{COMMAND_WORDS, Command, CommandDrain, CommandHub, CommandId, CommandInfo, CommandSender};
pub use schema::{CAMERA, Camera, FRAME_STATS, Field, FieldKind, FrameStats, NAVIGATION, Navigation, Prim, Record, STREAM_STATE, StreamState};
pub use server::{DEFAULT_PIPE, DEFAULT_PORT, Server, ServerConfig};
