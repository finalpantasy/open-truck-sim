//! Yard approach, obstacle-grid pathing, and stall recovery around [`Backing`].
//!
//! [`Backing`] expects the truck arrives near the unloading place's axis with
//! room to turn around. At yards where the entrance lane is offset or where
//! yard buildings, fences, or piles lie between the gate and the dock,
//! [`YardDriver`] uses a sampled [`YardGrid`] of static obstacles to:
//! 1. Route around obstacles via BFS waypoints to a clear staging point in
//!    front of the unloading place (`u` along `axis`),
//! 2. Pick the turn direction (`+r` vs `-r`) with more open clearance,
//! 3. Stop `Align` early when an obstacle lies ahead, and
//! 4. Reverse away (`Unstick`) if a forward maneuver stalls against something.

use std::collections::VecDeque;

use crate::backing::{Backing, Cmd, Input, Params, Phase};

/// 2D occupancy grid of static yard obstacles around an unloading place.
#[derive(Clone, Debug)]
pub struct YardGrid {
    pub origin_xz: [f64; 2],
    pub step: f64,
    pub n: usize,
    pub blocked: Vec<bool>,
}

impl YardGrid {
    pub fn new(origin_xz: [f64; 2], step: f64, n: usize, blocked: Vec<bool>) -> Self {
        Self { origin_xz, step, n, blocked }
    }

    fn cell_of(&self, p: [f64; 2]) -> Option<(usize, usize)> {
        let gx = ((p[0] - self.origin_xz[0]) / self.step).floor() as isize;
        let gz = ((p[1] - self.origin_xz[1]) / self.step).floor() as isize;
        if gx >= 0 && gz >= 0 && (gx as usize) < self.n && (gz as usize) < self.n {
            Some((gx as usize, gz as usize))
        } else {
            None
        }
    }

    fn center_of(&self, gx: usize, gz: usize) -> [f64; 2] {
        [self.origin_xz[0] + (gx as f64 + 0.5) * self.step, self.origin_xz[1] + (gz as f64 + 0.5) * self.step]
    }

    /// Cells that cover `m` metres.
    fn cells(&self, m: f64) -> isize {
        (m / self.step).ceil() as isize
    }

    /// True when nothing stands within `r` metres of `c` (ground outside the grid counts as open).
    fn clear_disc(&self, c: [f64; 2], r: f64) -> bool {
        let k = self.cells(r);
        for dz in -k..=k {
            for dx in -k..=k {
                let (x, z) = (dx as f64 * self.step, dz as f64 * self.step);
                if x * x + z * z <= r * r && self.is_blocked([c[0] + x, c[1] + z], 0) {
                    return false;
                }
            }
        }
        true
    }

    /// True when a truck that comes to `p` heading `h` can turn at radius `r` (`turn` 1.0 to the
    /// right, -1.0 to the left) until it points along `axis`, and go on 8 m, with nothing within
    /// 1.5 m of its middle line from 6 m behind `p` to 7 m ahead of it, and nothing in the inner
    /// part of the circle, where the trailer cuts the corner.
    fn turn_clear(&self, p: [f64; 2], h: [f64; 2], turn: f64, r: f64, axis: [f64; 2]) -> bool {
        let centre = [p[0] - h[1] * r * turn, p[1] + h[0] * r * turn];
        if !self.clear_disc(centre, r - 1.0) {
            return false;
        }
        let (mut pos, mut hd) = (p, h);
        let (sin, cos) = (turn / r).sin_cos();
        let mut straight = 0;
        let mut turned = 0.0;
        for _ in 0..(std::f64::consts::TAU * r) as usize + 8 {
            if hd[0] * axis[0] + hd[1] * axis[1] > 0.95 {
                straight += 1;
                if straight > 8 {
                    break;
                }
            } else {
                // Towards the right of a direction (x, z) is (-z, x).
                turned += 1.0 / r;
                if turned > MAX_TURN_RAD {
                    return false;
                }
                hd = [hd[0] * cos - hd[1] * sin, hd[1] * cos + hd[0] * sin];
            }
            pos = [pos[0] + hd[0], pos[1] + hd[1]];
            let mut s = -6.0;
            while s <= 7.0 {
                if self.is_blocked([pos[0] + hd[0] * s, pos[1] + hd[1] * s], self.cells(1.5)) {
                    return false;
                }
                s += 1.5;
            }
        }
        true
    }

    /// True when `(x, z)` is inside the grid and within `radius_cells` of a blocked cell.
    fn is_blocked(&self, p: [f64; 2], radius_cells: isize) -> bool {
        let Some((cx, cz)) = self.cell_of(p) else { return false };
        let (cx, cz) = (cx as isize, cz as isize);
        let n = self.n as isize;
        for dz in -radius_cells..=radius_cells {
            for dx in -radius_cells..=radius_cells {
                let (nx, nz) = (cx + dx, cz + dz);
                if nx >= 0 && nz >= 0 && nx < n && nz < n && self.blocked[nz as usize * self.n + nx as usize] {
                    return true;
                }
            }
        }
        false
    }

    /// The grid around `center` as text, one character a metre, x to the right and z down:
    /// `#` where something stands, the first letter of a mark's name at the mark.
    pub fn text(&self, center: [f64; 2], half_m: f64, marks: &[(&str, [f64; 2])]) -> String {
        let n = (half_m * 2.0) as usize;
        let mut out = String::new();
        for row in 0..n {
            for col in 0..n {
                let p = [center[0] - half_m + col as f64 + 0.5, center[1] - half_m + row as f64 + 0.5];
                let mark = marks.iter().find(|(_, m)| (m[0] - p[0]).abs() <= 0.5 && (m[1] - p[1]).abs() <= 0.5).and_then(|(name, _)| name.chars().next());
                // A character stands for a metre square: every cell in it counts (one sample per
                // character missed the posts that stopped trailers at Eddy's).
                let cells = (0.5 / self.step).floor() as isize;
                out.push(mark.unwrap_or(if self.is_blocked(p, cells.max(0)) { '#' } else { '.' }));
            }
            out.push('\n');
        }
        out
    }

    /// The grid in a place's own frame, one character a metre: a row for each metre `u` out from the
    /// node (`u_max` down to `u_min`), a column for each metre `v` to the axis's right (`-v_half` to
    /// `v_half`, so the right is on the right). `#` where something stands, `|` on the axis, marks as
    /// in [`YardGrid::text`] given in (u, v).
    pub fn text_uv(&self, origin: [f64; 2], axis: [f64; 2], u: (f64, f64), v_half: f64, marks: &[(&str, [f64; 2])]) -> String {
        let right = [-axis[1], axis[0]];
        let mut out = String::new();
        let mut row = u.1.floor();
        while row >= u.0 {
            out.push_str(&format!("{row:4} "));
            let mut col = -v_half.floor();
            while col <= v_half {
                let p = [origin[0] + axis[0] * row + right[0] * col, origin[1] + axis[1] * row + right[1] * col];
                let mark = marks.iter().find(|(_, m)| (m[0] - row).abs() <= 0.5 && (m[1] - col).abs() <= 0.5).and_then(|(name, _)| name.chars().next());
                // A character stands for a metre square: every cell in it counts (one sample per
                // character missed the posts that stopped trailers at Eddy's).
                let cells = (0.5 / self.step).floor() as isize;
                out.push(mark.unwrap_or(if self.is_blocked(p, cells.max(0)) { '#' } else if col == 0.0 { '|' } else { '.' }));
                col += 1.0;
            }
            out.push('\n');
            row -= 1.0;
        }
        out
    }

    /// True when nothing stands within `clear_m` of the straight line from `a` to `b`.
    /// Ground outside the grid counts as open.
    pub fn clear_line(&self, a: [f64; 2], b: [f64; 2], clear_m: f64) -> bool {
        let len = (b[0] - a[0]).hypot(b[1] - a[1]);
        let steps = (len / (self.step * 0.5)).ceil().max(1.0) as usize;
        let cells = (clear_m / self.step).ceil() as isize;
        (0..=steps).all(|i| {
            let t = i as f64 / steps as f64;
            !self.is_blocked([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t], cells)
        })
    }

    /// Counts clear (non-blocked) cells along circular arcs of radius `6 m`, `10 m`, and `14 m`.
    fn arc_clearance(&self, pos: [f64; 2], heading: [f64; 2], right_turn: bool) -> usize {
        let side = if right_turn { [-heading[1], heading[0]] } else { [heading[1], -heading[0]] };
        let mut clear = 0;
        for &r in &[6.0, 10.0, 14.0] {
            let center = [pos[0] + side[0] * r, pos[1] + side[1] * r];
            for k in 1..=10 {
                let a = (k as f64 / 10.0) * std::f64::consts::PI;
                let p = [
                    center[0] - side[0] * r * a.cos() + heading[0] * r * a.sin(),
                    center[1] - side[1] * r * a.cos() + heading[1] * r * a.sin(),
                ];
                if !self.is_blocked(p, self.cells(3.0).max(2)) {
                    clear += if k <= 5 { 2 } else { 1 };
                }
            }
        }
        clear
    }

    /// Finds a clear 2D path from `start` to `goal` using BFS on dilated cells,
    /// returning simplified world-space waypoints (excluding `start`, ending at `goal`).
    fn plan_path(&self, start: [f64; 2], goal: [f64; 2]) -> Vec<[f64; 2]> {
        let (Some(sc), Some(gc)) = (self.cell_of(start), self.cell_of(goal)) else {
            return vec![goal];
        };
        let n = self.n;
        // The truck's middle keeps this far from anything: 2.5 m, or one cell of a coarse grid.
        let grow = self.cells(2.5).max(1);
        let mut dilated = vec![false; n * n];
        for gz in 0..n {
            for gx in 0..n {
                if self.blocked[gz * n + gx] {
                    for dz in -grow..=grow {
                        for dx in -grow..=grow {
                            let (nx, nz) = (gx as isize + dx, gz as isize + dz);
                            if nx >= 0 && nz >= 0 && (nx as usize) < n && (nz as usize) < n {
                                dilated[nz as usize * n + nx as usize] = true;
                            }
                        }
                    }
                }
            }
        }
        // Always allow start and goal cells so the search can leave/enter.
        dilated[sc.1 * n + sc.0] = false;
        dilated[gc.1 * n + gc.0] = false;

        let mut prev = vec![usize::MAX; n * n];
        let mut q = VecDeque::new();
        let s_idx = sc.1 * n + sc.0;
        let g_idx = gc.1 * n + gc.0;
        prev[s_idx] = s_idx;
        q.push_back(sc);

        let dirs = [(1isize, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (1, -1), (-1, 1), (-1, -1)];
        let mut found = false;
        while let Some((x, z)) = q.pop_front() {
            if x == gc.0 && z == gc.1 {
                found = true;
                break;
            }
            for (dx, dz) in dirs {
                let (nx, nz) = (x as isize + dx, z as isize + dz);
                if nx < 0 || nz < 0 || (nx as usize) >= n || (nz as usize) >= n {
                    continue;
                }
                let (nx, nz) = (nx as usize, nz as usize);
                let idx = nz * n + nx;
                if !dilated[idx] && prev[idx] == usize::MAX {
                    prev[idx] = z * n + x;
                    q.push_back((nx, nz));
                }
            }
        }
        if !found {
            return vec![goal];
        }
        let mut raw = Vec::new();
        let mut cur = g_idx;
        while cur != s_idx {
            raw.push(self.center_of(cur % n, cur / n));
            cur = prev[cur];
        }
        raw.reverse();
        // Subsample every ~10 m, always keeping the final goal.
        let mut pts = Vec::new();
        let mut last = start;
        for p in &raw {
            if (p[0] - last[0]).hypot(p[1] - last[1]) >= 10.0 {
                pts.push(*p);
                last = *p;
            }
        }
        if pts.last().is_none_or(|p| (p[0] - goal[0]).hypot(p[1] - goal[1]) > 2.0) {
            pts.push(goal);
        }
        pts
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Approach,
    Back,
    Unstick,
}

/// Yard-entry and backing controller for a single unloading place.
pub struct YardDriver {
    backing: Backing,
    params: Params,
    grid: Option<YardGrid>,
    waypoints: Vec<[f64; 2]>,
    wp_idx: usize,
    mode: Mode,
    return_to: Mode,
    stalled_s: f64,
    since: f64,
    travelled: f64,
    last_steer: f32,
    unstick_steer: f32,
    pulses: u32,
    wait: f64,
    unstick_count: u32,
    /// The staging point and the point that leads into it, kept for a truck that starts its backing
    /// where it stopped and finds neither turn round clear there.
    stage: ([f64; 2], Option<[f64; 2]>),
    restaged: bool,
    pub log: Option<String>,
    origin: [f64; 2],
    axis: [f64; 2],
    /// `OTS_YARD_TRACE`: where the truck (T) and the trailer's tail (t) went, (u, v), a metre apart.
    trace: Option<Vec<(&'static str, [f64; 2])>>,
}

/// The longest turn round at full lock the yard driver plans: past about half a circle the trailer folds beyond what the cab clears.
const MAX_TURN_RAD: f64 = 3.4;
const APPROACH_SPEED: f64 = 4.0;
/// A short lot's leaning line crosses the place's axis this far out, metres.
const KNEE_M: f64 = 18.0;
const UNSTICK_SPEED: f64 = 1.6;
const STALL_SPEED: f32 = 0.35;
const STALL_TRIGGER_S: f64 = 1.8;
const UNSTICK_DIST_M: f64 = 8.0;
const UNSTICK_MAX_S: f64 = 14.0;

impl YardDriver {
    /// Creates a driver from the truck's arrival position (`truck_pos`) to the
    /// unloading place (`origin`, `axis` pointing out over the lot).
    pub fn new(origin: [f64; 2], axis: [f64; 2], truck_pos: [f64; 2], params: Params, grid: Option<YardGrid>) -> Self {
        Self::build(origin, axis, truck_pos, params, grid, None)
    }

    /// `true_axis`: a short lot's place axis, when `axis` is the line leaning off it that the rig straightens on.
    fn build(origin: [f64; 2], axis: [f64; 2], truck_pos: [f64; 2], params: Params, grid: Option<YardGrid>, true_axis: Option<[f64; 2]>) -> Self {
        let backing = Backing::new(origin, axis, params);
        let (u, v) = backing.uv(truck_pos);
        let need_approach = v.abs() > 14.0 || u > 45.0;
        // The circle the truck turns at nearly full lock, with a metre to spare.
        let r = params.wheelbase / (params.max_steer * 0.95).tan().max(0.2) + 1.0;
        let (stage_pt, lead) = Self::pick_stage_point(origin, axis, &backing, grid.as_ref(), u, truck_pos, r);
        let mut backing = backing;
        if let Some(t) = true_axis {
            backing.set_bend(t, KNEE_M);
        } else if let Some(g) = &grid {
            // After its turn the rig needs about 40 m to pull straight. Where the axis is not free
            // that far out, it straightens on a line beside the axis, on the side it turned on,
            // and the backing takes out the rest.
            let right = [-axis[1], axis[0]];
            let at = |u: f64, v: f64| [origin[0] + axis[0] * u + right[0] * v, origin[1] + axis[1] * u + right[1] * v];
            let (su, sv) = backing.uv(stage_pt);
            let side = if sv < 0.0 { -1.0 } else { 1.0 };
            // The truck stops lining up where something stands 1.5 m from its middle within 7 m ahead, and
            // it runs up to a metre off its line: the axis wants 2.5 m clear. A lane on the turn's own
            // side first, then on the far side of the axis (re_train Bakersfield: a pile 2 m right of
            // the axis 50 m out stopped the rig with its trailer still 12 m off; 3 m left is free).
            let lane = [0.0, 3.0, 6.0, 9.0, 12.0, 15.0, -3.0, -6.0, -9.0].into_iter().map(|d| d * side).find(|&lv| g.clear_line(at(su.max(16.0), lv), at(su + 40.0, lv), if lv == 0.0 { 2.5 } else { 3.5 }));
            if std::env::var_os("OTS_JOB_DEBUG").is_some() {
                println!("yard: stage at {su:.1} out, {sv:+.1} beside; lane {lane:?}; axis 16..{:.0} clear {}", su.max(16.0), g.clear_line(at(16.0, 0.0), at(su.max(16.0), 0.0), 1.5));
            }
            if let Some(lv) = lane.filter(|lv| *lv != 0.0) {
                backing.set_lane(lv);
                if std::env::var_os("OTS_JOB_DEBUG").is_some() {
                    println!("yard: the axis is not free for 40 m past the turn; the rig straightens {lv:+.0} m beside it");
                }
            } else if !g.clear_line(at(16.0, 0.0), at(su.max(16.0), 0.0), 1.5) {
                // Between the place and the turn something stands within 1.5 m of the axis, half the
                // truck's width and a margin: back through on the nearest line beside it that is clear
                // (American Lines: a logo sign and a construction light stand 4 m apart 48 m out,
                // the gap's middle a metre right of the axis).
                let mut u_near = 16.0;
                while u_near < su && g.clear_line(at(u_near, 0.0), at(u_near + 0.5, 0.0), 1.5) {
                    u_near += 0.5;
                }
                let gate = (1..=8).flat_map(|k| [0.25 * f64::from(k), -0.25 * f64::from(k)]).find(|&c| g.clear_line(at(u_near - 4.0, c), at(su.max(u_near + 4.0), c), 1.5));
                if let Some(c) = gate {
                    backing.set_gate(c, u_near);
                }
                if std::env::var_os("OTS_JOB_DEBUG").is_some() {
                    println!("yard: something stands within 1.5 m of the axis {u_near:.1} m out; {}", gate.map_or("no line beside it within 2 m is clear".into(), |c| format!("the rig backs through on a line {c:+.2} m beside it")));
                }
            }
            if lane.is_none() && backing.gate_line().is_none() && !g.clear_line(at(16.0, 0.0), at(su + 40.0, 0.0), 1.5) {
                // A short lot: nothing straight out from the place leaves the rig room to straighten (Angel
                // City Airport, job 3 seed 3: parked cars on the axis 39 m out, a 22 m rig). Lean the line the
                // rig straightens on off the axis, into the open, crossing it `KNEE_M` out; the backing bends
                // back onto the axis round the crossing.
                let knee = at(KNEE_M, 0.0);
                let lean = [20.0f64, 30.0, 40.0, 50.0].into_iter().flat_map(|d| [d, -d]).find(|&deg| {
                    let (s, c) = deg.to_radians().sin_cos();
                    let a = [axis[0] * c + right[0] * s, axis[1] * c + right[1] * s];
                    g.clear_line(at(4.0, 0.0), knee, 1.5) && g.clear_line(knee, [knee[0] + a[0] * 34.0, knee[1] + a[1] * 34.0], 2.0)
                });
                if let Some(deg) = lean {
                    let (s, c) = deg.to_radians().sin_cos();
                    let a = [axis[0] * c + right[0] * s, axis[1] * c + right[1] * s];
                    if std::env::var_os("OTS_JOB_DEBUG").is_some() {
                        println!("yard: the axis leaves no room to straighten; the rig straightens on a line {deg:+.0} degrees off it, crossing it {KNEE_M:.0} m out");
                    }
                    return Self::build(origin, a, truck_pos, params, grid, Some(axis));
                }
            }
        }
        let waypoints = if need_approach { Self::way_to_stage(grid.as_ref(), truck_pos, stage_pt, lead) } else { Vec::new() };
        Self {
            backing,
            params,
            grid,
            waypoints,
            wp_idx: 0,
            mode: if need_approach { Mode::Approach } else { Mode::Back },
            return_to: Mode::Back,
            stalled_s: 0.0,
            since: 0.0,
            travelled: 0.0,
            last_steer: 0.0,
            unstick_steer: 0.0,
            pulses: 0,
            wait: 0.0,
            unstick_count: 0,
            stage: (stage_pt, lead),
            restaged: need_approach,
            log: None,
            origin,
            axis,
            trace: std::env::var_os("OTS_YARD_TRACE").map(|_| Vec::new()),
        }
    }

    fn way_to_stage(grid: Option<&YardGrid>, truck: [f64; 2], stage_pt: [f64; 2], lead: Option<[f64; 2]>) -> Vec<[f64; 2]> {
        match (grid, lead) {
            (Some(g), Some(lead)) => {
                let mut way = g.plan_path(truck, lead);
                way.push(stage_pt);
                way
            }
            (Some(g), None) => g.plan_path(truck, stage_pt),
            (None, _) => vec![stage_pt],
        }
    }

    /// With `OTS_YARD_TRACE` set: the yard in the place's frame with where the truck (T) and the
    /// trailer's tail (t) went so far, the node P.
    pub fn trace_map(&self) -> Option<String> {
        let (g, trace) = (self.grid.as_ref()?, self.trace.as_ref()?);
        let mut marks = trace.clone();
        marks.push(("P", [0.0, 0.0]));
        Some(g.text_uv(self.origin, self.axis, (-4.0, 70.0), 70.0, &marks))
    }

    fn pick_stage_point(origin: [f64; 2], axis: [f64; 2], backing: &Backing, grid: Option<&YardGrid>, u_start: f64, truck: [f64; 2], r: f64) -> ([f64; 2], Option<[f64; 2]>) {
        let right = [-axis[1], axis[0]];
        let default_u = if u_start < 20.0 { 36.0 } else { 26.0 };
        let Some(g) = grid else {
            return ([origin[0] + axis[0] * default_u, origin[1] + axis[1] * default_u], None);
        };
        let at =|u: f64, v: f64| [origin[0] + axis[0] * u + right[0] * v, origin[1] + axis[1] * u + right[1] * v];
        // The truck's side of the axis; standing on it, the side with more room.
        let v0 = backing.uv(truck).1;
        let sides: &[f64] = if v0 > 3.0 {
            &[1.0]
        } else if v0 < -3.0 {
            &[-1.0]
        } else {
            &[1.0, -1.0]
        };
        // The turn onto the axis ends where the staging point says: the truck comes to a point
        // beside the axis, turns at `r` until it points out of the place and is then on the axis.
        // Coming at a right angle the point is `r` beside the axis, coming straight at the place
        // `2 r`, already pointing out 0. The nearest such point wins whose turning circle is clear
        // and from which the axis is clear back to the place and on for the rig to straighten.
        // Where the lot is too narrow for that, the turn may end up to 4 m short of the axis: lining
        // up and backing take that out. The truck is led to the point through one 10 m before it,
        // so that it comes the way the turn was laid out for.
        // Where something stands on the axis (within 1.5 m) nearest the place, from 16 m out.
        let mut u_block = 16.0;
        while u_block < 90.0 && g.clear_line(at(u_block, 0.0), at(u_block + 0.5, 0.0), 1.5) {
            u_block += 0.5;
        }
        let mut second: Option<([f64; 2], Option<[f64; 2]>, f64)> = None;
        // The truck's own side first. A turn on it that stages past something standing on the axis
        // would back the rig through that, so then the other side gets a look short of it (Angel City
        // Airport, job 3 seed 3: raised kerbs beside the truck's side, a parked car across the axis 40 m out).
        let other = [-sides[0]];
        for (pass, side_set) in [sides, &other[..]].into_iter().enumerate() {
            if pass == 1 && (sides.len() > 1 || second.is_some_and(|s| s.2 < u_block)) {
                break;
            }
        for &(u, short) in &[(18.0, 0.0), (24.0, 0.0), (24.0, 2.0), (24.0, 4.0), (30.0, 0.0), (30.0, 2.0), (30.0, 4.0), (36.0, 0.0), (36.0, 2.0), (36.0, 4.0), (44.0, 0.0), (52.0, 0.0), (60.0, 0.0), (70.0, 0.0), (80.0, 0.0)] {
            if pass == 1 && u + 4.0 > u_block {
                break;
            }
            for &side in side_set {
                let mut p = at(u, 0.0);
                let (mut h, mut turn) = (axis, 1.0);
                for _ in 0..3 {
                    let d = [p[0] - truck[0], p[1] - truck[1]];
                    let len = d[0].hypot(d[1]).max(1.0);
                    h = [d[0] / len, d[1] / len];
                    let cos = h[0] * axis[0] + h[1] * axis[1];
                    let beside = side * (r * (1.0 - cos) - short).max(0.0);
                    p = at(u, beside);
                    // The circle's middle lies at right angles to the way the truck comes, on the side
                    // the axis points to; for a truck coming straight at the place, on the axis's side.
                    // A point beside the axis turns towards it, which is the turn the backing drives:
                    // a truck coming 15 degrees off head-on was checked on the turn away from the axis
                    // (American Lines, job 9 seed 1), and the driven turn ran its trailer through cones.
                    let hr = [-h[1], h[0]];
                    let out = hr[0] * axis[0] + hr[1] * axis[1];
                    turn = if beside.abs() > 0.5 {
                        side
                    } else if out.abs() > 0.2 {
                        out.signum()
                    } else if (hr[0] * right[0] + hr[1] * right[1]) * side < 0.0 {
                        1.0
                    } else {
                        -1.0
                    };
                }
                let (near, turns) = (g.is_blocked(p, g.cells(2.5)), g.turn_clear(p, h, turn, r, axis));
                if std::env::var_os("OTS_JOB_DEBUG").is_some() {
                    println!("yard: staging {u:.0} m out, {:.1} m beside (turn radius {r:.1} m, {}): {}{}", backing.uv(p).1, if turn > 0.0 { "right" } else { "left" }, if near { "something within 2.5 m; " } else { "" }, if turns { "the turn is clear" } else { "the turn is not clear" });
                }
                if near || !turns {
                    continue;
                }
                let lead = [p[0] - h[0] * 10.0, p[1] - h[1] * 10.0];
                let lead = (!g.is_blocked(lead, g.cells(2.5)) && g.clear_line(lead, p, 2.0)).then_some(lead);
                if pass == 0 && g.clear_line(at(16.0, 0.0), at(u + r + 16.0, 0.0), 1.5) {
                    return (p, lead);
                }
                if pass == 1 {
                    if std::env::var_os("OTS_JOB_DEBUG").is_some() {
                        println!("yard: something stands on the axis {u_block:.1} m out; staging on the other side, {u:.0} m out");
                    }
                    return (p, lead);
                }
                second.get_or_insert((p, lead, u));
            }
        }
        }
        second.map_or((at(default_u, 0.0), None), |(p, lead, _)| (p, lead))
    }
    pub fn done(&self) -> bool {
        self.backing.done()
    }

    fn pursue(&self, i: &Input, target: [f64; 2]) -> f32 {
        let right = [-i.heading[1], i.heading[0]];
        let (dx, dz) = (target[0] - i.truck[0], target[1] - i.truck[1]);
        let (x, z) = (dx * right[0] + dz * right[1], dx * i.heading[0] + dz * i.heading[1]);
        let angle = if z <= 0.5 {
            self.params.max_steer.copysign(x)
        } else {
            (self.params.wheelbase * 2.0 * x / (x * x + z * z).max(1.0)).atan()
        };
        (angle / self.params.max_steer).clamp(-1.0, 1.0) as f32
    }

    fn speed_to(i: &Input, target: f64, forward: bool) -> (f32, f32) {
        let have = if forward { f64::from(i.speed) } else { -f64::from(i.speed) };
        if have > target + 0.25 {
            (0.0, ((have - target) * 0.5).clamp(0.15, 0.8) as f32)
        } else {
            (((target - have) * 0.35).clamp(0.0, 0.5) as f32, 0.0)
        }
    }

    fn gear_gate(&mut self, i: &Input, reverse: bool, c: Cmd) -> Cmd {
        let right = if reverse { i.gear < 0 } else { i.gear > 0 };
        if right {
            self.pulses = 0;
            self.wait = 0.0;
            return c;
        }
        let mut out = Cmd { reverse, brake: 0.7, ..Cmd::default() };
        if i.speed.abs() > 0.4 {
            return out;
        }
        self.wait -= i.dt;
        if self.pulses < 2 {
            if self.wait <= 0.0 {
                out.gear_up = !reverse;
                out.gear_down = reverse;
                self.pulses += 1;
                self.wait = 0.6;
            }
        } else if self.wait < -2.5 {
            self.pulses = 0;
        } else {
            out.brake = 0.0;
            out.throttle = 0.3;
            out.steer = c.steer;
        }
        out
    }

    fn obstacle_ahead(&self, i: &Input, dist_m: f64) -> bool {
        let Some(g) = &self.grid else { return false };
        let steps = (dist_m / 2.0).ceil() as usize;
        for k in 1..=steps {
            let d = k as f64 * 2.0;
            if g.is_blocked([i.truck[0] + i.heading[0] * d, i.truck[1] + i.heading[1] * d], g.cells(1.5).max(1)) {
                return true;
            }
        }
        false
    }

    /// Advances one frame and returns driving controls.
    pub fn step(&mut self, i: &Input) -> Cmd {
        self.since += i.dt;
        if let Some(trace) = self.trace.as_mut() {
            let (t, k) = (self.backing.uv(i.truck), self.backing.uv(i.tail));
            let last = trace.iter().rev().find(|(n, _)| *n == "T").map(|(_, p)| *p);
            if last.is_none_or(|p| (p[0] - t.0).hypot(p[1] - t.1) >= 1.0) {
                trace.push(("T", [t.0, t.1]));
                trace.push(("t", [k.0, k.1]));
            }
        }
        match self.mode {
            Mode::Approach => {
                self.travelled += f64::from(i.speed.max(0.0)) * i.dt;
                while self.wp_idx + 1 < self.waypoints.len() {
                    let wp = self.waypoints[self.wp_idx];
                    if (wp[0] - i.truck[0]).hypot(wp[1] - i.truck[1]) < 6.0 {
                        self.wp_idx += 1;
                    } else {
                        break;
                    }
                }
                let target = self.waypoints.get(self.wp_idx).copied().unwrap_or(i.truck);
                let dist = (target[0] - i.truck[0]).hypot(target[1] - i.truck[1]);
                let at_last = self.wp_idx + 1 >= self.waypoints.len();
                // The turn was laid out from the staging point: start it there, or where the truck
                // draws level with the point. Starting within 5 m of it moved the circle as far and ran
                // the cab into a cone the planned circle clears (American Lines, job 9 seed 1).
                let along = (target[0] - i.truck[0]) * i.heading[0] + (target[1] - i.truck[1]) * i.heading[1];
                if (at_last && (dist < 1.5 || along < 0.5 && dist < 5.0)) || self.travelled > 95.0 {
                    self.mode = Mode::Back;
                    self.since = 0.0;
                    self.stalled_s = 0.0;
                    if let Some(g) = &self.grid {
                        let cr = g.arc_clearance(i.truck, i.heading, true);
                        let cl = g.arc_clearance(i.truck, i.heading, false);
                        self.log = Some(format!("yard: staged ({dist:.1} m from target, {} wps, cr={cr} cl={cl}), starting backing", self.waypoints.len()));
                    } else {
                        self.log = Some(format!("yard: staged ({dist:.1} m from target, {} waypoints), starting backing", self.waypoints.len()));
                    }
                    return self.step(i);
                }
                if self.since > 2.0 && i.speed.abs() < STALL_SPEED && i.gear > 0 {
                    self.stalled_s += i.dt;
                } else {
                    self.stalled_s = 0.0;
                }
                if self.stalled_s > STALL_TRIGGER_S && self.unstick_count < 4 {
                    self.enter_unstick(Mode::Approach);
                    return self.step(i);
                }
                let steer = self.pursue(i, target);
                self.last_steer = steer;
                let (throttle, brake) = Self::speed_to(i, APPROACH_SPEED, true);
                self.gear_gate(i, false, Cmd { steer, throttle, brake, reverse: false, ..Cmd::default() })
            }
            Mode::Back => {
                if matches!(self.backing.phase, Phase::Align | Phase::Recover) && self.obstacle_ahead(i, 7.0) {
                    // No more room ahead: back from here, however the rig stands.
                    let _ = self.backing.reverse_out_of_room(i);
                } else if self.backing.phase == Phase::Align && self.obstacle_ahead(i, 10.0) {
                    let _ = self.backing.try_reverse_early(i);
                } else if self.backing.phase == Phase::PullUp && self.obstacle_ahead(i, 7.0) {
                    if std::env::var_os("OTS_JOB_DEBUG").is_some() {
                        let (u, v) = self.backing.uv(i.truck);
                        let (hu, hv) = (i.heading[0] * self.axis[0] + i.heading[1] * self.axis[1], -i.heading[0] * self.axis[1] + i.heading[1] * self.axis[0]);
                        println!("yard: pull-up blocked ahead: truck {u:.1} out, {v:+.1} beside, heading ({hu:+.2} out, {hv:+.2} right)");
                    }
                    self.backing.end_pull_up(i);
                }
                if self.backing.turn_open() && let Some(g) = &self.grid {
                    // The backing's own pick of the turn round looks at the axis only: where that turn runs
                    // into something and the other one is clear, take the other (Angel City Airport, job 3
                    // seed 3: the truck came in facing the place and turned towards a sign 23 m beside the axis).
                    let r = self.params.wheelbase / (self.params.max_steer * 0.95).tan().max(0.2) + 1.0;
                    let want = self.backing.preferred_turn(i);
                    let clear = |right: bool| g.turn_clear(i.truck, i.heading, if right { 1.0 } else { -1.0 }, r, self.axis);
                    if !clear(want) && clear(!want) {
                        self.backing.set_turn(!want);
                        if std::env::var_os("OTS_JOB_DEBUG").is_some() {
                            println!("yard: the {} turn round is not clear, the {} one is: taking it", if want { "right" } else { "left" }, if want { "left" } else { "right" });
                        }
                    } else if !clear(want) && !self.restaged {
                        // Neither turn round is clear where the lane follower handed over (the same
                        // airport: a parked car on the right, the entrance sign on the left): drive to
                        // the staging point, whose turn was checked, and start from there.
                        self.restaged = true;
                        let (stage_pt, lead) = self.stage;
                        self.waypoints = Self::way_to_stage(Some(g), i.truck, stage_pt, lead);
                        self.wp_idx = 0;
                        self.travelled = 0.0;
                        self.since = 0.0;
                        self.stalled_s = 0.0;
                        self.mode = Mode::Approach;
                        self.log = Some(format!("yard: neither turn round is clear here; driving to the staging point ({} waypoints)", self.waypoints.len()));
                        return self.step(i);
                    }
                }
                let cmd = self.backing.step(i);
                if let Some(l) = self.backing.log.take() {
                    self.log = Some(l);
                }
                let forward_phase = matches!(self.backing.phase, Phase::Turn | Phase::Align | Phase::Recover);
                if forward_phase && self.since > 2.0 && i.speed.abs() < STALL_SPEED && i.gear > 0 {
                    self.stalled_s += i.dt;
                } else {
                    self.stalled_s = 0.0;
                }
                if self.stalled_s > STALL_TRIGGER_S && self.unstick_count < 4 {
                    if self.backing.phase == Phase::Turn {
                        self.backing.flip_turn();
                    }
                    self.enter_unstick(Mode::Back);
                    return self.step(i);
                }
                self.last_steer = cmd.steer;
                cmd
            }
            Mode::Unstick => {
                self.travelled += f64::from((-i.speed).max(0.0)) * i.dt;
                if self.travelled >= UNSTICK_DIST_M || self.since >= UNSTICK_MAX_S {
                    if i.speed.abs() > 0.25 {
                        return Cmd { brake: 0.6, reverse: false, ..Cmd::default() };
                    }
                    let backed = self.travelled;
                    self.mode = self.return_to;
                    self.since = 0.0;
                    self.stalled_s = 0.0;
                    self.travelled = 0.0;
                    self.pulses = 0;
                    self.wait = 0.0;
                    if self.mode == Mode::Back {
                        let _ = self.backing.reverse_after_unstick(i);
                    }
                    self.log = Some(format!("yard: unstuck after backing {backed:.1} m -> {:?}", self.mode));
                    return self.step(i);
                }
                let (throttle, brake) = Self::speed_to(i, UNSTICK_SPEED, false);
                self.gear_gate(i, true, Cmd { steer: self.unstick_steer, throttle, brake, reverse: true, ..Cmd::default() })
            }
        }
    }

    fn enter_unstick(&mut self, return_to: Mode) {
        self.unstick_count += 1;
        self.return_to = return_to;
        self.mode = Mode::Unstick;
        self.since = 0.0;
        self.stalled_s = 0.0;
        self.travelled = 0.0;
        self.pulses = 0;
        self.wait = 0.0;
        self.unstick_steer = 0.0;
        self.log = Some(format!("yard: forward stall -> reversing away (attempt {})", self.unstick_count));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_approach_when_already_in_front_of_spot() {
        // 40 m out and 8.6 m beside: close enough to turn in without staging (past 45 m it stages).
        let yd = YardDriver::new([0.0, 0.0], [1.0, 0.0], [40.0, -8.6], Params { wheelbase: 7.2, max_steer: 0.6 }, None);
        assert_eq!(yd.mode, Mode::Back);
    }

    #[test]
    fn stages_when_arriving_beside_or_behind_spot() {
        let yd = YardDriver::new([0.0, 0.0], [-1.0, 0.0], [-14.0, 44.0], Params { wheelbase: 7.2, max_steer: 0.6 }, None);
        assert_eq!(yd.mode, Mode::Approach);
    }

    #[test]
    fn clear_line_sees_a_fence_end() {
        // 40 m square in half-metre cells, a fence along z = 10 m from x = 20 m to the east edge.
        let n = 80;
        let mut blocked = vec![false; n * n];
        for gx in 40..n {
            blocked[20 * n + gx] = true;
        }
        let g = YardGrid::new([0.0, 0.0], 0.5, n, blocked);
        assert!(!g.clear_line([30.0, 14.0], [15.0, 5.0], 1.5), "through the fence");
        assert!(!g.clear_line([19.0, 14.0], [19.0, 5.0], 1.5), "past its end with under 1.5 m to spare");
        assert!(g.clear_line([30.0, 14.0], [10.0, 12.0], 1.5), "along it, 2 m and more away");
        assert!(g.clear_line([15.0, 16.0], [15.0, 4.0], 1.5), "round its end, 5 m away");
        assert!(g.text([20.0, 10.0], 3.0, &[("Truck", [17.5, 7.5])]).starts_with("T.....\n"));
    }

    #[test]
    fn bfs_routes_around_blocked_wall() {
        // 10x10 grid, 2 m/cell, wall across x=10 m for z in 0..14 m
        let mut blocked = vec![false; 100];
        for gz in 0..7 {
            blocked[gz * 10 + 5] = true;
        }
        let g = YardGrid::new([0.0, 0.0], 2.0, 10, blocked);
        let path = g.plan_path([3.0, 3.0], [17.0, 3.0]);
        assert!(path.len() >= 2, "expected detour around wall: {path:?}");
        assert!(path.iter().any(|p| p[1] >= 14.0), "expected path to pass south of wall: {path:?}");
    }
}
