//! Road event data: master, event definition keys with their defaults, cutscene units and the load
//! fix-up (spec road-events section 1, rules R1 to R4).

use wts_formats::sii::Unit;

/// Degrees to radians as the game's fix-up applies it (R1).
const DEG: f32 = 0.017453292;

/// `journey_road_event_master.sii`: three arrays indexed by set (spec 1.1).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Master {
    pub max_count: Vec<u32>,
    pub min_distance: Vec<f32>,
    pub probability: Vec<f32>,
}

impl Master {
    /// Stock values: set 0 = 100, 1500 m, 0.017; set 1 = 100, 30 m, 0.5.
    pub fn stock() -> Master {
        Master { max_count: vec![100, 100], min_distance: vec![1500.0, 30.0], probability: vec![0.017, 0.5] }
    }

    pub fn from_unit(u: &Unit) -> Master {
        Master {
            max_count: u.all("max_road_events_count").filter_map(|v| v.trim().parse().ok()).collect(),
            min_distance: u.all("min_road_events_distance").filter_map(num).collect(),
            probability: u.all("probability").filter_map(num).collect(),
        }
    }

    /// The set count is the array length.
    pub fn set_count(&self) -> usize {
        self.max_count.len()
    }
}

/// How a layer cutscene picks its tokens (spec 1.4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SequenceMode {
    #[default]
    Random,
    Pseudo,
    Fixed,
}

/// `journey_events_cutscene` (spec 1.4). Widths are lengths along the road.
#[derive(Clone, Debug, PartialEq)]
pub struct Cutscene {
    pub name: String,
    pub token_count: usize,
    pub left_width: f32,
    pub right_width: f32,
    pub sequence_mode: SequenceMode,
    pub lane_height: f32,
    pub align_buildings: bool,
}

impl Default for Cutscene {
    fn default() -> Self {
        Cutscene {
            name: String::new(),
            token_count: 0,
            left_width: -1.0,
            right_width: -1.0,
            sequence_mode: SequenceMode::Random,
            lane_height: -1.0,
            align_buildings: false,
        }
    }
}

impl Cutscene {
    pub fn from_unit(u: &Unit) -> Cutscene {
        let mut c = Cutscene { name: u.name.clone(), token_count: u.all("cutscene_tokens").count(), ..Default::default() };
        if let Some(v) = u.get("left_width").and_then(num) {
            c.left_width = v;
        }
        if let Some(v) = u.get("right_width").and_then(num) {
            c.right_width = v;
        }
        if let Some(v) = u.get("lane_height").and_then(num) {
            c.lane_height = v;
        }
        c.sequence_mode = match u.get("sequence_mode").map(str::trim) {
            Some("1") | Some("pseudo") => SequenceMode::Pseudo,
            Some("2") | Some("fixed") => SequenceMode::Fixed,
            _ => SequenceMode::Random,
        };
        c.align_buildings = u.get("align_buildings").is_some_and(truth);
        c
    }

    /// Both widths positive: the cutscene can be a layer (R39, R47).
    pub fn is_layer(&self) -> bool {
        self.left_width > 0.0 && self.right_width > 0.0
    }
}

/// A sign cutscene with its distance (R40, R50).
#[derive(Clone, Debug, PartialEq)]
pub struct SignSet {
    pub cutscene: Cutscene,
    pub distance: f32,
}

/// `journey_events_road_event` with every key and its default (spec 1.2). Curves are stored as
/// cosines after [`RoadEventDef::fix_up`]; before that they are degrees.
#[derive(Clone, Debug, PartialEq)]
pub struct RoadEventDef {
    pub name: String,
    pub set_idx: u32,
    pub start_cutscene: Option<Cutscene>,
    pub end_cutscene: Option<Cutscene>,
    pub layer_cutscenes: Vec<Cutscene>,
    pub mirror_cutscenes: Vec<Cutscene>,
    pub layer_min_curve: Vec<f32>,
    pub layer_max_curve: Vec<f32>,
    pub min_length: f32,
    pub max_length: f32,
    pub min_shoulder_space: f32,
    pub max_shoulder_space: f32,
    pub traffic_block: bool,
    pub weight: f32,
    pub countries: Vec<String>,
    pub excluded_countries: Vec<String>,
    pub min_time_constraint: u32,
    pub max_time_constraint: u32,
    pub min_duration: f32,
    pub area_tag: Option<String>,
    pub slow_down_passing: bool,
    pub centerline_displacement: bool,
    pub bridge_forbidden: bool,
    pub tunnel_forbidden: bool,
    pub left_hand_traffic: bool,
    pub allowed_lane_types: Vec<String>,
    pub excluded_lane_types: Vec<String>,
    pub allowed_road_looks: Vec<String>,
    pub excluded_road_looks: Vec<String>,
    pub remove_map_sign: bool,
    pub inner_lane_allowed: bool,
    pub center_lane_allowed: bool,
    pub outer_lane_allowed: bool,
    pub allowed_lanes_count: Vec<u32>,
    pub mirror_active: bool,
    pub forward_allowed: bool,
    pub backward_allowed: bool,
    pub semaphore_profile_1x1: Option<String>,
    pub signs_outer: Vec<SignSet>,
    pub signs_inner: Vec<SignSet>,
    /// Largest `left_width + right_width` over the layer cutscenes (R3), set by `fix_up`.
    pub layer_step: f32,
}

impl Default for RoadEventDef {
    /// The values the game sets before reading the file (spec 1.2).
    fn default() -> Self {
        RoadEventDef {
            name: String::new(),
            set_idx: 0,
            start_cutscene: None,
            end_cutscene: None,
            layer_cutscenes: vec![],
            mirror_cutscenes: vec![],
            layer_min_curve: vec![],
            layer_max_curve: vec![],
            min_length: -1.0,
            max_length: 100000.0,
            min_shoulder_space: -1.0,
            max_shoulder_space: 100.0,
            traffic_block: false,
            weight: 1.0,
            countries: vec![],
            excluded_countries: vec![],
            min_time_constraint: 0,
            max_time_constraint: 1440,
            min_duration: 0.0,
            area_tag: None,
            slow_down_passing: false,
            centerline_displacement: false,
            bridge_forbidden: false,
            tunnel_forbidden: false,
            left_hand_traffic: false,
            allowed_lane_types: vec![],
            excluded_lane_types: vec![],
            allowed_road_looks: vec![],
            excluded_road_looks: vec![],
            remove_map_sign: false,
            inner_lane_allowed: false,
            center_lane_allowed: false,
            outer_lane_allowed: false,
            allowed_lanes_count: vec![],
            mirror_active: false,
            forward_allowed: true,
            backward_allowed: true,
            semaphore_profile_1x1: None,
            signs_outer: vec![],
            signs_inner: vec![],
            layer_step: 0.0,
        }
    }
}

/// The parent queue holds at most this many entries; then an error line and processing stops (spec 11c item 8).
pub const MAX_PARENT_QUEUE: usize = 17;

impl RoadEventDef {
    /// Reads a unit: its own keys first, then a queue of parents (each parent's own parents are appended;
    /// at most 17 entries). For every key the unit takes a parent's value only while its own value still
    /// equals the default and the parent's differs from it, so the first non-default parent wins; arrays
    /// are copied whole, never merged (spec 11c item 8). The obsolete `parent` key is the last entry of parents[] (11c b).
    /// `units` finds a parent unit by name, `cutscene` a cutscene unit. Run [`RoadEventDef::fix_up`] after.
    pub fn from_unit<'a>(
        unit: &'a Unit,
        units: &dyn Fn(&str) -> Option<&'a Unit>,
        cutscene: &dyn Fn(&str) -> Option<Cutscene>,
    ) -> RoadEventDef {
        let mut d = RoadEventDef::default();
        d.read(unit, cutscene);
        let mut queue: std::collections::VecDeque<&'a Unit> = std::collections::VecDeque::new();
        let push = |q: &mut std::collections::VecDeque<&'a Unit>, u: &Unit| {
            // The obsolete `parent` key (logged "Obsolete 'parent'" by the game) becomes the last entry of parents[].
            for p in u.all("parents").chain(u.all("parent")) {
                if let Some(pu) = units(p.trim()) {
                    q.push_back(pu);
                }
            }
        };
        push(&mut queue, unit);
        let mut taken = 0;
        while let Some(pu) = queue.pop_front() {
            taken += 1;
            if taken > MAX_PARENT_QUEUE {
                break; // "Maximal inheritance iteration count (16) reached"
            }
            let mut pd = RoadEventDef::default();
            pd.read(pu, cutscene);
            d.inherit(&pd);
            push(&mut queue, pu);
        }
        d.name = unit.short_name().to_string();
        d
    }

    /// Takes the parent's value for every key still at its default (arrays whole).
    fn inherit(&mut self, p: &RoadEventDef) {
        let d = RoadEventDef::default();
        macro_rules! take { ($($f:ident),*) => { $( if self.$f == d.$f && p.$f != d.$f { self.$f = p.$f.clone(); } )* }; }
        take!(set_idx, start_cutscene, end_cutscene, layer_cutscenes, mirror_cutscenes, layer_min_curve, layer_max_curve,
            min_length, max_length, min_shoulder_space, max_shoulder_space, traffic_block, weight, countries,
            excluded_countries, min_time_constraint, max_time_constraint, min_duration, area_tag, slow_down_passing,
            centerline_displacement, bridge_forbidden, tunnel_forbidden, left_hand_traffic, allowed_lane_types,
            excluded_lane_types, allowed_road_looks, excluded_road_looks, remove_map_sign, inner_lane_allowed,
            center_lane_allowed, outer_lane_allowed, allowed_lanes_count, mirror_active, forward_allowed,
            backward_allowed, semaphore_profile_1x1, signs_outer, signs_inner);
    }

    /// The unit's own keys only.
    fn read(&mut self, u: &Unit, cut: &dyn Fn(&str) -> Option<Cutscene>) {
        let list = |k: &str| -> Option<Vec<String>> {
            let v: Vec<String> = u.all(k).map(|s| s.trim().to_string()).collect();
            (!v.is_empty()).then_some(v)
        };
        let cuts = |k: &str| -> Option<Vec<Cutscene>> {
            list(k).map(|v| v.iter().filter_map(|n| cut(n)).collect())
        };
        let nums = |k: &str| -> Option<Vec<f32>> {
            list(k).map(|v| v.iter().filter_map(|s| num(s)).collect())
        };
        macro_rules! set { ($f:ident, $k:literal, $conv:expr) => { if let Some(v) = u.get($k).and_then($conv) { self.$f = v; } }; }
        macro_rules! flag { ($f:ident, $k:literal) => { if let Some(v) = u.get($k) { self.$f = truth(v); } }; }
        set!(set_idx, "set_idx", |s: &str| s.trim().parse().ok());
        set!(min_length, "min_length", num);
        set!(max_length, "max_length", num);
        set!(min_shoulder_space, "min_shoulder_space", num);
        set!(max_shoulder_space, "max_shoulder_space", num);
        set!(weight, "weight", num);
        set!(min_time_constraint, "min_time_constraint", |s: &str| s.trim().parse().ok());
        set!(max_time_constraint, "max_time_constraint", |s: &str| s.trim().parse().ok());
        set!(min_duration, "min_duration", num);
        flag!(traffic_block, "traffic_block");
        flag!(slow_down_passing, "slow_down_passing");
        flag!(centerline_displacement, "centerline_displacement");
        flag!(bridge_forbidden, "bridge_forbidden");
        flag!(tunnel_forbidden, "tunnel_forbidden");
        flag!(left_hand_traffic, "left_hand_traffic");
        flag!(remove_map_sign, "remove_map_sign");
        flag!(inner_lane_allowed, "inner_lane_allowed");
        flag!(center_lane_allowed, "center_lane_allowed");
        flag!(outer_lane_allowed, "outer_lane_allowed");
        flag!(mirror_active, "mirror_active");
        flag!(forward_allowed, "forward_allowed");
        flag!(backward_allowed, "backward_allowed");
        if let Some(n) = u.get("start_cutscene") {
            self.start_cutscene = cut(n.trim());
        }
        if let Some(n) = u.get("end_cutscene") {
            self.end_cutscene = cut(n.trim());
        }
        if let Some(v) = cuts("layer_cutscenes") {
            self.layer_cutscenes = v;
        }
        if let Some(v) = cuts("mirror_cutscenes") {
            self.mirror_cutscenes = v;
        }
        if let Some(v) = nums("layer_min_curve") {
            self.layer_min_curve = v;
        }
        if let Some(v) = nums("layer_max_curve") {
            self.layer_max_curve = v;
        }
        if let Some(v) = list("countries") {
            self.countries = v;
        }
        if let Some(v) = list("excluded_countries") {
            self.excluded_countries = v;
        }
        if let Some(v) = list("allowed_lane_types") {
            self.allowed_lane_types = v;
        }
        if let Some(v) = list("excluded_lane_types") {
            self.excluded_lane_types = v;
        }
        if let Some(v) = list("allowed_road_looks") {
            self.allowed_road_looks = v;
        }
        if let Some(v) = list("excluded_road_looks") {
            self.excluded_road_looks = v;
        }
        if let Some(v) = list("allowed_lanes_count") {
            self.allowed_lanes_count = v.iter().filter_map(|s| s.parse().ok()).collect();
        }
        if let Some(t) = u.get("area_tag") {
            self.area_tag = Some(t.trim().to_string());
        }
        if let Some(t) = u.get("semaphore_profile_1x1") {
            self.semaphore_profile_1x1 = Some(t.trim().to_string());
        }
        for (side, outer) in [("outer", true), ("inner", false)] {
            let names = list(&format!("signs_cutscenes_{side}"));
            let dists = nums(&format!("signs_distances_{side}"));
            if let Some(names) = names {
                let dists = dists.unwrap_or_default();
                let v: Vec<SignSet> = names
                    .iter()
                    .enumerate()
                    // Missing distances are padded with 0 (R2).
                    .filter_map(|(i, n)| cut(n).map(|c| SignSet { cutscene: c, distance: dists.get(i).copied().unwrap_or(0.0) }))
                    .collect();
                if outer {
                    self.signs_outer = v;
                } else {
                    self.signs_inner = v;
                }
            }
        }
    }

    /// The fix-up after load (R1 to R4). Runs once.
    pub fn fix_up(&mut self) {
        let n = self.layer_cutscenes.len();
        for v in self.layer_min_curve.iter_mut().chain(self.layer_max_curve.iter_mut()) {
            *v = (*v * DEG).cos();
        }
        // R2: short arrays are padded with the 0 degree / 90 degree cosines.
        while self.layer_min_curve.len() < n {
            self.layer_min_curve.push(1.0);
        }
        while self.layer_max_curve.len() < n {
            self.layer_max_curve.push((90.0f32 * DEG).cos());
        }
        // R3
        self.layer_step = self.layer_cutscenes.iter().map(|c| c.left_width + c.right_width).fold(0.0, f32::max);
        // R4
        self.min_length += 0.1;
        self.max_length += 0.1;
    }

    /// An event whose set index is outside the master's range is removed at load (spec 1.1).
    pub fn set_in_range(&self, master: &Master) -> bool {
        (self.set_idx as usize) < master.set_count()
    }
}

fn num(s: &str) -> Option<f32> {
    let s = s.trim();
    if let Some(h) = s.strip_prefix('&') {
        return u32::from_str_radix(h, 16).ok().map(f32::from_bits);
    }
    s.parse().ok()
}

fn truth(s: &str) -> bool {
    s.trim() == "true"
}
