//! Stock `traffic_data` values (ATS 1.62), read from the running game.
//!
//! Source: `A:/dev/wts-re/specs/parts/traffic-params-measured.md` (every value
//! [measured]); the formulas that use them are in `specs/traffic.md`. A float2
//! `(x, y)` is a `[f32; 2]`. Units: m, s, m/s.

/// `max_vehicle_count`, times `g_traffic` (spec 3.5).
pub const MAX_VEHICLE_COUNT: f32 = 50.0;
/// `vehicle_cache_refresh`.
pub const VEHICLE_CACHE_REFRESH: f32 = 5.0;
/// `spawn_frequency_bias`: the spawn timer draw range.
pub const SPAWN_FREQUENCY_BIAS: [f32; 2] = [0.5, 1.5];
/// `spawn_frequency_speed_factors`: (camera ground speed m/s, factor), after (0, 1).
pub const SPAWN_FREQUENCY_SPEED_FACTORS: [[f32; 2]; 4] = [[5.556, 1.0], [25.0, 2.0], [55.556, 3.0], [83.333, 4.0]];
pub const SPAWN_DISTANCE_FORWARD: f32 = 600.0;
pub const SPAWN_DISTANCE_BACKWARD: f32 = 200.0;
pub const SPAWN_DISTANCE_MIN: f32 = 80.0;
/// `spawn_items_update_delay`: spawn points are rebuilt this often.
pub const SPAWN_ITEMS_UPDATE_DELAY: f32 = 1.0;
pub const REMOVE_DISTANCE_FORWARD: f32 = 800.0;
pub const REMOVE_DISTANCE_BACKWARD: f32 = 250.0;
pub const REMOVE_DISTANCE_MIN: f32 = 150.0;
/// `remove_render_timer_min`: a vehicle must be unseen this long to be removed.
pub const REMOVE_RENDER_TIMER_MIN: f32 = 4.0;
/// `speed_lane_default` (140 km/h).
pub const SPEED_LANE_DEFAULT: f32 = 38.889;
/// `speed_lane_intervals_min` (70 km/h).
pub const SPEED_LANE_INTERVALS_MIN: f32 = 19.444;
pub const SPEED_LANE_COEF_RANGE: [f32; 2] = [0.95, 1.10];
/// `speed_lane_coef_gap` (1/65).
pub const SPEED_LANE_COEF_GAP: f32 = 0.015_385;
/// `vehicle_mass_speed_min`.
pub const VEHICLE_MASS_SPEED_MIN: f32 = 5.0;
pub const VEHICLE_MASS_SLOPE_COEF: f32 = 1.0;
pub const ENV_FACTOR_SUNLIGHT: [f32; 2] = [5.0, 7000.0];
pub const ENV_FACTOR_WETNESS: [f32; 2] = [0.1, 1.0];
pub const ENV_FACTOR_RAIN: [f32; 2] = [0.0, 0.8];
pub const ENV_FACTOR_FOG_DENSITY: [f32; 2] = [0.0, 0.02];
pub const ENV_FACTOR_FOG_OFFSET: f32 = 100.0;
/// Built in; the file's line is commented out.
pub const AI_SAFETY_MODIFIER: f32 = 0.3;
pub const AI_PATIENCE_MODIFIER: f32 = 0.0;
pub const AI_ITEM_CACHE_DISTANCE_MIN: f32 = 100.0;
pub const AI_ITEM_CACHE_TIME: f32 = 3.0;
pub const AI_SPEED_THRESHOLD: f32 = 0.2;
pub const AI_SAFE_DISTANCE_CRASH: f32 = 10.0;
pub const AI_STOP_DISTANCE: [f32; 2] = [0.4, 1.3];
pub const AI_SPACING_TIME: [f32; 2] = [0.6, 2.0];
pub const AI_PATIENCE_TIME: [f32; 2] = [1.0, 4.0];
pub const AI_AVOID_SPEED_COEF: [f32; 2] = [0.6, 1.0];
pub const AI_HORN_DELAY: [f32; 2] = [4.0, 8.0];
pub const AI_BLINK_DELAY: [f32; 2] = [3.0, 6.0];
pub const AI_CHANGE_LANE_TIME: f32 = 2.5;
pub const AI_CHANGE_LANE_DISTANCE: f32 = 10.0;
pub const AI_OVERTAKE_TIME: f32 = 3.0;
pub const AI_DECELERATION_COEF: [f32; 2] = [0.1, 0.25];
pub const AI_SPEED_COEF_SUNLIGHT: [f32; 2] = [0.9, 1.0];
pub const AI_SPEED_COEF_WETNESS: [f32; 2] = [0.93, 0.98];
pub const AI_SPEED_COEF_FOG: [f32; 2] = [0.85, 0.95];
pub const AI_SPEED_COEF_CURVATURE: [f32; 2] = [0.9, 1.1];
pub const AI_SPEED_COEF_DANGEROUS_ACTOR: [f32; 2] = [0.25, 0.5];
pub const AI_SPEED_COEF_PREFERRED: [f32; 2] = [0.8, 1.1];
pub const AI_LOW_PROBABILITY_COEF: f32 = 0.2;
pub const AI_YIELD_MAX_SPEED: [f32; 2] = [18.0, 26.0];
pub const AI_YIELD_WAIT_TIME: [f32; 2] = [20.0, 30.0];
pub const AI_YIELD_TIMEOUT: [f32; 2] = [3.0, 5.0];

/// 50 km/h: the floor of the environment slow-down and the uneven-road speed (spec 5.3).
pub const SPEED_FLOOR: f32 = 13.889;
/// Leader slower than this (5 km/h) is a stopped obstacle (spec 6).
pub const STOPPED_LEADER: f32 = 1.389;

/// Mover inputs a `traffic_vehicle_type` gets when its file leaves them unset,
/// by the type's speed class (spec 5.5 "Mover inputs a vehicle file leaves
/// out", [code]; car engine_power 70, decelerations 9 / 7 and safe distances
/// 0.6 / 0.8 also [measured] on 42 live AI vehicles). A vehicle's own unset
/// field takes its type's value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TypeDefaults {
    /// m/s.
    pub max_speed: f32,
    /// kg.
    pub mass: f32,
    pub engine_power: f32,
    pub deceleration_limit: f32,
    pub safe_distance: f32,
    pub suspension_coef: f32,
}

impl TypeDefaults {
    pub const TRUCK: TypeDefaults = TypeDefaults { max_speed: 25.0, mass: 10_500.0, engine_power: 330.0, deceleration_limit: 7.0, safe_distance: 0.8, suspension_coef: 0.6 };
    pub const BUS: TypeDefaults = TypeDefaults { max_speed: 27.78, mass: 15_000.0, engine_power: 200.0, deceleration_limit: 8.0, safe_distance: 0.8, suspension_coef: 0.6 };
    /// Car, tram, train and every other class.
    pub const OTHER: TypeDefaults = TypeDefaults { max_speed: 41.67, mass: 1500.0, engine_power: 70.0, deceleration_limit: 9.0, safe_distance: 0.6, suspension_coef: 0.6 };
}

/// `lerp(a, b, t) = a + (b - a) t`.
#[inline]
pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Element 0 of `ai_drag_length_limits` (def/traffic_data.sii holds `(6, 10)`): the cap of the steer drag length for a vehicle whose
/// `displacement_limit` is below 0 (traffic-complete 27.84w item 1), meters.
pub const AI_DRAG_LENGTH_LIMIT: f32 = 6.0;
