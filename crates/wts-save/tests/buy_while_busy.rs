//! truck-dealer-complete 4.3 / first-job.md 10.1: a first truck bought during a quick job goes to the
//! HQ garage as `my_vehicles[0]`, the job's truck stays assigned, and the message is `td_msg_first_and_busy`.
use wts_save::first::{game, CareerStart};
use wts_save::game::{GameSave, Placement, Purchase, RuntimeOffer, Take, TextUnit};

fn at() -> Placement {
    Placement { pos: [10.0, 0.0, 20.0], rot: [1.0, 0.0, 0.0, 0.0] }
}

fn vehicle(name: &str) -> TextUnit {
    let mut v = TextUnit { kind: "vehicle".into(), name: name.into(), fields: vec![] };
    v.set("license_plate", "\"X\"");
    v
}

fn career() -> GameSave {
    use wts_save::first::FirstJob;
    let job = FirstJob { cargo: "big_tyres".into(), source: ("bit_rd_wrk".into(), "bakersfield".into()), target: ("ai_car_whs".into(), "bakersfield".into()), cargo_kg: 1000.0, planned_km: 1, target_at: [5.0, 0.0, 5.0] };
    let start = CareerStart { hq_city: "bakersfield".into(), money: 500_000, locked_screens: vec![], game_time: 600, truck: "kenworth.w900".into(), truck_at: at(), trailer: Some(("lodeking.renow_drop".into(), at(), true)), job: Some(job), face: 10, garages: wts_save::first::GARAGE_ORDER.iter().map(|c| c.to_string()).collect(), driver_pool: vec![], used: None, relations: [0; 20] };
    let mut g = game(&start).unwrap();
    g.finish_delivered_job(false).unwrap();
    g
}

fn purchase() -> Purchase {
    Purchase { truck: vec![vehicle("bought")], price: 100_000, garage: "garage.bakersfield".into(), city: "city.bakersfield".into(), spawn: at(), owned: "vehicle.volvo.vnl2018".into() }
}

#[test]
fn quick_job_buy_goes_to_the_hq_garage_and_says_busy() {
    let mut g = career();
    let mut trailer = TextUnit { kind: "trailer".into(), name: "t".into(), fields: vec![] };
    trailer.set("trailer_definition", "trailer_def.scs.box.single_53f.dryvan");
    let take = Take { company: "company.volatile.re_train.bakersfield".into(), slot: 0, now: 700, time_lower_limit: 100, time_upper_limit: 400, cargo_model_index: 3, is_articulated: false, truck: Some(vec![vehicle("company_truck")]), trailer: vec![trailer], last_reported_fuel: 100.0, targets: [Some(at()), Some(at()), None], truck_pose: Some(at()), trailer_pose: at(), trailer_attached: true };
    let offer = RuntimeOffer { cargo: "cargo.jet_inlet_cowl".into(), target: "re_train.bakersfield".into(), shortest_distance_km: 2, ferry_time: 0, ferry_price: 0, urgency: 1, units_count: 4, fill_ratio: 1.0 };
    g.take_job_offer(&take, &offer).expect("the take");
    let player = g.first("player").unwrap();
    let before = g.id(g.id(player, "assigned_vehicles").unwrap().unwrap().pipe_block(&g), "vehicle").unwrap();
    assert!(g.busy_on_job());
    let (id, msg) = g.buy_first_truck_msg(&purchase()).expect("the purchase");
    assert_eq!(msg.key(), "td_msg_first_and_busy");
    let gb = g.block_of(&wts_save::text::parse_id("garage.bakersfield").unwrap()).unwrap();
    assert!(g.ids(gb, "vehicles").unwrap().contains(&id), "the truck is in the HQ garage");
    let mine = g.block_of(&g.ids(player, "my_vehicles").unwrap()[0]).unwrap();
    assert_eq!(g.id(mine, "vehicle").unwrap(), Some(id.clone()));
    // The job's truck is still the assigned vehicle.
    let after = g.id(g.id(player, "assigned_vehicles").unwrap().unwrap().pipe_block(&g), "vehicle").unwrap();
    assert_eq!(before, after);
    assert_ne!(after, Some(id));
    assert!(g.busy_on_job(), "the job goes on");
}

#[test]
fn buy_without_a_job_says_first_bought() {
    let mut g = career();
    let (_, msg) = g.buy_first_truck_msg(&purchase()).expect("the purchase");
    assert_eq!(msg.key(), "td_msg_first_bought");
}

trait PipeBlock {
    fn pipe_block(self, g: &GameSave) -> usize;
}
impl PipeBlock for wts_save::bsii::Id {
    fn pipe_block(self, g: &GameSave) -> usize {
        g.block_of(&self).unwrap()
    }
}
