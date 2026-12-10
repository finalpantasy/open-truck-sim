//! Rules of the stock first job's take that need no world or UI (firstjob-complete.md section 5, lane D): which
//! truck, where the slot trailer stands, where the truck is put, which route starts, the journey timer, the refusal
//! guards and the log lines. The pool and the score are `market::first_job`.

/// What the first job is driven with (firstjob-complete D R15, D-26).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobTruck {
    /// `/def/vehicle/truck_desktop/<brand>.sii`: odometer 0, wear 0, fuel full (D R20 step 4).
    Desktop(String),
    /// `/def/vehicle/truck_company/<name>.sii`: the offer's own truck, seeded like a Freight Market job.
    Company(String),
}

/// firstjob-complete D R15: a non-empty profile `brand` gives the desktop truck, else the offer's `company_truck`.
pub fn job_truck(brand: &str, company_truck: &str) -> Option<JobTruck> {
    if !brand.is_empty() {
        Some(JobTruck::Desktop(brand.to_string()))
    } else if !company_truck.is_empty() {
        Some(JobTruck::Company(company_truck.to_string()))
    } else {
        None
    }
}

/// firstjob-complete D R20 step 6, D-30: `last_reported_fuel` is the tank size times the fuel fraction.
pub fn last_reported_fuel(tank_size: f32, fraction: f32) -> f32 {
    tank_size * fraction
}

/// A position and rotation (`[w, x, y, z]`, the save's order).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub position: [f64; 3],
    pub rotation: [f64; 4],
}

/// firstjob-complete D R33, D-52, trailer-parking.md L2: the slot trailer stands at the offer's saved `trailer_place`
/// when that list is not empty (its first entry), else at the company load node stored for the slot index with the
/// node's position and rotation unchanged. `None` (no node for that slot): placing fails and the offer gets the "no
/// trailer" mark, which takes it out of the first-job pool (D R10).
pub fn slot_trailer_pose(trailer_place: &[Pose], load_nodes: &[Pose], slot: usize) -> Option<Pose> {
    trailer_place.first().or_else(|| load_nodes.get(slot)).copied()
}

fn rotate(q: [f64; 4], v: [f64; 3]) -> [f64; 3] {
    let (w, qv) = (q[0], [q[1], q[2], q[3]]);
    let cross = |a: [f64; 3], b: [f64; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let t = cross(qv, v).map(|x| 2.0 * x);
    let u = cross(qv, t);
    [v[0] + w * t[0] + u[0], v[1] + w * t[1] + u[1], v[2] + w * t[2] + u[2]]
}

/// firstjob-complete D R20 step 5, D-27, D-29, R36: the truck's pose so its fifth wheel (`fifth_wheel`, truck space)
/// sits on the trailer's kingpin (`kingpin`, trailer space), with the trailer's rotation and no gap. The trailer
/// does not move.
pub fn truck_pose_on_trailer(trailer: Pose, kingpin: [f64; 3], fifth_wheel: [f64; 3]) -> Pose {
    let k = rotate(trailer.rotation, kingpin);
    let f = rotate(trailer.rotation, fifth_wheel);
    Pose { position: [trailer.position[0] + k[0] - f[0], trailer.position[1] + k[1] - f[1], trailer.position[2] + k[2] - f[2]], rotation: trailer.rotation }
}

/// Where the first GPS route leads (firstjob-complete D R21, D-40).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteTo {
    TargetCompany,
    Trailer,
}

/// firstjob-complete D R21, D-40, D R34: with a company truck (the truck is hitched at once) the route goes to the
/// target company; without a truck string the trailer stays unhitched at the node and the route leads to it.
pub fn route_to(truck: Option<&JobTruck>) -> RouteTo {
    if truck.is_some() { RouteTo::TargetCompany } else { RouteTo::Trailer }
}

/// firstjob-complete D R35, D-36: the journey-event (detour) timer is armed with the minutes left to the deadline only
/// when the player's level is at least `journey_events_detour_data.minimal_level` (2 in stock); a new career is level 0.
pub fn journey_timer(level: u32, minimal_level: u32, minutes_to_deadline: u32) -> Option<u32> {
    (level >= minimal_level).then_some(minutes_to_deadline)
}

/// What a click on an offer of a job screen does while the first job is not done (firstjob-complete D R25, D R26, D-45).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TakeGuard {
    Nothing,
    /// `no_cancel_first_job`
    NoCancelFirstJob,
    /// "You have got a delivery pending!" with a "View Current Job" button.
    FinishCurrentJobFirst,
    Proceed,
}

/// The guard order of D R26: no offer selected, then `player.flags` bit 3 clear, then an existing truck, bus or car job.
pub fn take_guard(offer_selected: bool, first_job_done: bool, has_job: bool) -> TakeGuard {
    if !offer_selected {
        TakeGuard::Nothing
    } else if !first_job_done {
        TakeGuard::NoCancelFirstJob
    } else if has_job {
        TakeGuard::FinishCurrentJobFirst
    } else {
        TakeGuard::Proceed
    }
}

/// firstjob-complete D R16: "First job selected from: <source> to <target>", the source without its
/// `company.volatile.` prefix.
pub fn selected_line(source: &str, target: &str) -> String {
    format!("First job selected from: {} to {}", source.strip_prefix("company.volatile.").unwrap_or(source), target)
}

/// firstjob-complete D R23: the two log lines of an empty pool; stock then runs `quit`.
pub fn empty_pool_lines(hq_city: &str) -> [String; 2] {
    [format!("No valid offers found for player's HQ city '{hq_city}'"), "Error generating first job!".to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: [f64; 4] = [1.0, 0.0, 0.0, 0.0];

    #[test]
    fn d_r15_brand_wins_over_the_company_truck() {
        assert_eq!(job_truck("kenworth_t680", "x"), Some(JobTruck::Desktop("kenworth_t680".into())));
        assert_eq!(job_truck("", "volvo_vnl"), Some(JobTruck::Company("volvo_vnl".into())));
        assert_eq!(job_truck("", ""), None);
    }

    #[test]
    fn d_r20_fuel_is_tank_times_fraction() {
        assert_eq!(last_reported_fuel(1000.0, 1.0), 1000.0);
        assert_eq!(last_reported_fuel(400.0, 0.5), 200.0);
    }

    #[test]
    fn d_r33_slot_trailer_takes_the_saved_place_then_the_slot_node() {
        let a = Pose { position: [1.0, 2.0, 3.0], rotation: ID };
        let n0 = Pose { position: [10.0, 0.0, 0.0], rotation: ID };
        let n1 = Pose { position: [20.0, 0.0, 0.0], rotation: ID };
        assert_eq!(slot_trailer_pose(&[], &[n0, n1], 1), Some(n1));
        assert_eq!(slot_trailer_pose(&[a], &[n0, n1], 1), Some(a));
        // D-52: no node for the slot: placing fails, the offer is marked "no trailer".
        assert_eq!(slot_trailer_pose(&[], &[n0], 3), None);
    }

    #[test]
    fn d_r20_5_truck_fifth_wheel_lands_on_the_kingpin_with_the_trailer_rotation() {
        // Trailer turned 90 degrees about +y: its local -z axis points along world -x.
        let h = std::f64::consts::FRAC_1_SQRT_2;
        let t = Pose { position: [100.0, 5.0, 50.0], rotation: [h, 0.0, h, 0.0] };
        let truck = truck_pose_on_trailer(t, [0.0, 1.2, -1.0], [0.0, 1.0, 7.0]);
        assert_eq!(truck.rotation, t.rotation);
        // Fifth wheel in world space must equal the kingpin in world space.
        let fw = rotate(truck.rotation, [0.0, 1.0, 7.0]);
        let kp = rotate(t.rotation, [0.0, 1.2, -1.0]);
        for i in 0..3 {
            assert!((truck.position[i] + fw[i] - (t.position[i] + kp[i])).abs() < 1e-9);
        }
        // R36: with an unrotated trailer the truck stands ahead of it, about 8 m (kingpin 1 m from the origin, 7 m of cab).
        let flat = truck_pose_on_trailer(Pose { position: [0.0; 3], rotation: ID }, [0.0, 1.2, 1.0], [0.0, 1.0, -7.0]);
        assert!((flat.position[1] - 0.2).abs() < 1e-9 && flat.position[0] == 0.0 && flat.position[2] == 8.0);
    }

    #[test]
    fn d_r21_route_goes_to_the_target_with_a_truck_else_to_the_trailer() {
        assert_eq!(route_to(job_truck("k", "").as_ref()), RouteTo::TargetCompany);
        assert_eq!(route_to(None), RouteTo::Trailer);
    }

    #[test]
    fn d_r35_journey_timer_is_not_armed_on_a_new_career() {
        assert_eq!(journey_timer(0, 2, 90), None);
        assert_eq!(journey_timer(1, 2, 90), None);
        assert_eq!(journey_timer(2, 2, 90), Some(90));
    }

    #[test]
    fn d_r26_guard_order() {
        assert_eq!(take_guard(false, false, true), TakeGuard::Nothing);
        assert_eq!(take_guard(true, false, true), TakeGuard::NoCancelFirstJob);
        assert_eq!(take_guard(true, true, true), TakeGuard::FinishCurrentJobFirst);
        assert_eq!(take_guard(true, true, false), TakeGuard::Proceed);
    }

    #[test]
    fn d_r16_r23_log_lines() {
        assert_eq!(selected_line("company.volatile.ent_whs.san_diego", "hs_mkt.san_diego"), "First job selected from: ent_whs.san_diego to hs_mkt.san_diego");
        assert_eq!(empty_pool_lines("barstow")[0], "No valid offers found for player's HQ city 'barstow'");
        assert_eq!(empty_pool_lines("barstow")[1], "Error generating first job!");
    }
}
