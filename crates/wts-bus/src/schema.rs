//! Self-describing plain-data records.
//!
//! A channel carries one record type. The record's schema (field names,
//! primitive types, array lengths, units and byte offsets) travels with the
//! channel, so a client that has never seen the Rust type can still decode
//! every value exactly.

/// Primitive field types a record may contain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prim {
    U8,
    U16,
    U32,
    U64,
    I8,
    I16,
    I32,
    I64,
    F32,
    F64,
}

impl Prim {
    /// Size in bytes.
    pub const fn size(self) -> usize {
        match self {
            Prim::U8 | Prim::I8 => 1,
            Prim::U16 | Prim::I16 => 2,
            Prim::U32 | Prim::I32 | Prim::F32 => 4,
            Prim::U64 | Prim::I64 | Prim::F64 => 8,
        }
    }

    /// Name used in the JSON schema.
    pub const fn name(self) -> &'static str {
        match self {
            Prim::U8 => "u8",
            Prim::U16 => "u16",
            Prim::U32 => "u32",
            Prim::U64 => "u64",
            Prim::I8 => "i8",
            Prim::I16 => "i16",
            Prim::I32 => "i32",
            Prim::I64 => "i64",
            Prim::F32 => "f32",
            Prim::F64 => "f64",
        }
    }
}

/// One field of a record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Field {
    pub name: &'static str,
    pub ty: Prim,
    /// 1 for a scalar, N for a fixed array `[T; N]`.
    pub count: u32,
    /// Unit of the value ("m", "ns", "rad"), or "" when it has none.
    pub unit: &'static str,
    /// Byte offset inside the record.
    pub offset: u32,
}

/// Maps a Rust field type to its schema type. Implemented for the primitive
/// numbers and fixed arrays of them.
pub trait FieldKind: Copy + 'static {
    const TY: Prim;
    const COUNT: u32;
}

macro_rules! prim_kind {
    ($($t:ty => $p:ident),*) => {$(
        impl FieldKind for $t { const TY: Prim = Prim::$p; const COUNT: u32 = 1; }
        impl<const N: usize> FieldKind for [$t; N] { const TY: Prim = Prim::$p; const COUNT: u32 = N as u32; }
    )*};
}
prim_kind!(u8 => U8, u16 => U16, u32 => U32, u64 => U64, i8 => I8, i16 => I16, i32 => I32, i64 => I64, f32 => F32, f64 => F64);

/// A plain-data value that can travel on the bus.
///
/// # Safety
/// The type must be `repr(C)`, contain only [`FieldKind`] fields, have no
/// padding bytes, and `FIELDS` must describe it exactly. Use [`bus_record!`],
/// which checks all of that at compile time.
pub unsafe trait Record: Copy + Send + Sync + 'static {
    const FIELDS: &'static [Field];
}

/// Declares a bus record: a `repr(C)` struct plus its schema.
///
/// ```
/// wts_bus::bus_record! {
///     /// Wheel speeds.
///     pub struct Wheels {
///         pub rpm: [f32; 4] => "rpm",
///         pub locked: u32 => "",
///         pub _pad: u32 => "",
///     }
/// }
/// ```
///
/// Compilation fails if the struct would contain padding; add an explicit
/// spare field in that case.
#[macro_export]
macro_rules! bus_record {
    ($(#[$meta:meta])* $vis:vis struct $name:ident {
        $($(#[$fmeta:meta])* $fvis:vis $field:ident : $ty:ty => $unit:literal),* $(,)?
    }) => {
        $(#[$meta])*
        #[repr(C)]
        #[derive(Clone, Copy, Debug, PartialEq)]
        $vis struct $name {
            $($(#[$fmeta])* $fvis $field: $ty,)*
        }
        const _: () = assert!(
            ::core::mem::size_of::<$name>() == 0 $(+ ::core::mem::size_of::<$ty>())*,
            "bus record has padding bytes; add an explicit spare field"
        );
        unsafe impl $crate::Record for $name {
            const FIELDS: &'static [$crate::Field] = &[
                $($crate::Field {
                    name: stringify!($field),
                    ty: <$ty as $crate::FieldKind>::TY,
                    count: <$ty as $crate::FieldKind>::COUNT,
                    unit: $unit,
                    offset: ::core::mem::offset_of!($name, $field) as u32,
                },)*
            ];
        }
    };
}

bus_record! {
    /// `camera` channel, version 1: the render camera as the simulation set it.
    pub struct Camera {
        /// World position, map metres.
        pub position: [f64; 3] => "m",
        /// Orientation quaternion, x y z w.
        pub orientation: [f32; 4] => "quat_xyzw",
        /// Vertical field of view.
        pub fov_y: f32 => "rad",
        pub aspect: f32 => "",
    }
}

bus_record! {
    /// `frame_stats` channel, version 1.
    pub struct FrameStats {
        pub frame: u64 => "",
        pub cpu_frame_ns: u64 => "ns",
        pub gpu_frame_ns: u64 => "ns",
    }
}

bus_record! {
    /// `stream_state` channel, version 1: sector streaming counters.
    pub struct StreamState {
        pub sectors_loaded: u32 => "",
        pub sectors_loading: u32 => "",
        pub sectors_queued: u32 => "",
        /// Sector the camera is in, x then z.
        pub camera_sector: [i32; 2] => "sector",
    }
}

bus_record! {
    /// `navigation` channel, version 1: the GPS route's shown pair (gps-complete.md 8.2), each clamped at 0 (8.5);
    /// 0 and 0 with no route or an invalid one.
    pub struct Navigation {
        /// Distance left on the route, game metres.
        pub distance: f32 => "m",
        /// Time left on the route, game seconds.
        pub time: f32 => "s",
    }
}

/// Channel name and schema version of the first engine channels.
pub const CAMERA: (&str, u32) = ("camera", 1);
pub const FRAME_STATS: (&str, u32) = ("frame_stats", 1);
pub const STREAM_STATE: (&str, u32) = ("stream_state", 1);
pub const NAVIGATION: (&str, u32) = ("navigation", 1);
