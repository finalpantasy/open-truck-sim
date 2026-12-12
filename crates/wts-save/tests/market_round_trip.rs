//! A published market is written into the career save and read back slot for slot.
use wts_save::first::{game, CareerStart};
use wts_save::game::Placement;
use wts_save::text::parse_id;
use wts_save::market_units::{publish, taken, CompanyUnit, MarketSave, OfferUnit};

fn start() -> CareerStart {
    let at = Placement { pos: [0.0; 3], rot: [1.0, 0.0, 0.0, 0.0] };
    CareerStart { hq_city: "bakersfield".into(), money: 1500, locked_screens: vec![], game_time: 600, truck: "kenworth.w900".into(), truck_at: at, trailer: None, job: None, face: 10, garages: vec![], driver_pool: vec![], used: None, relations: [0; 20] }
}

#[test]
fn market_slots_events_and_taken_survive_the_save() {
    let offer = OfferUnit { target: "pic_mkt.garden_city".into(), expiration: 705, urgency: 1, km: 66, ferry_time: 0, ferry_price: 0, cargo: "cargo.flour".into(), company_truck: "westernstar_49x_s72".into(), trailer_variant: "trailer.scs_dry53f".into(), trailer_definition: "trailer_def.scs.box.single_53f.dryvan".into(), units: 22 };
    publish(MarketSave { companies: vec![CompanyUnit { id: "gld_frm.dodge_city".into(), offers: vec![Some(offer), None], due: vec![705, 650], seeds: vec![1162, 1459], state: 0, discovered: true }] });
    let g = game(&start()).expect("save");
    let cb = g.block_of(&parse_id("company.volatile.gld_frm.dodge_city").unwrap()).expect("company");
    let ids = g.ids(cb, "job_offer").unwrap();
    assert_eq!(ids.len(), 2);
    let ob = g.block_of(&ids[0]).unwrap();
    assert_eq!(g.text(ob, "target").unwrap(), "pic_mkt.garden_city");
    assert_eq!(g.int(ob, "units_count").unwrap(), 22);
    assert_eq!(g.int(ob, "expiration_time").unwrap(), 705);
    assert_eq!(g.all("economy_event").len(), 2);
    assert_eq!(g.all("job_offer_data").len(), 2);
    // The queue lists both events.
    let q = g.first("economy_event_queue").unwrap();
    assert_eq!(g.ids(q, "data").unwrap().len(), 2);
    // A taken slot is written empty and keeps its event.
    taken("gld_frm.dodge_city", 0);
    let g = game(&start()).unwrap();
    let cb = g.block_of(&parse_id("company.volatile.gld_frm.dodge_city").unwrap()).unwrap();
    let ob = g.block_of(&g.ids(cb, "job_offer").unwrap()[0]).unwrap();
    assert_eq!(g.text(ob, "target").unwrap(), "");
    assert_eq!(g.all("economy_event").len(), 2);
}

#[test]
fn set_market_fills_a_first_style_save_and_reloads() {
    use wts_save::market_units::{CompanyUnit, MarketSave};
    let mut g = game(&start()).unwrap();
    let before = g.all("company").len();
    let m = MarketSave { companies: vec![CompanyUnit { id: "gld_frm.dodge_city".into(), offers: vec![None, None, None], due: vec![700, 710, 720], seeds: vec![1, 2], state: 1, discovered: false }] };
    assert!(g.set_market(&m).unwrap());
    assert_eq!(g.all("company").len(), 1, "was {before}");
    assert_eq!(g.all("economy_event").len(), 3);
    let eco = g.first("economy").unwrap();
    assert_eq!(g.ids(eco, "companies").unwrap().len(), 1, "the economy owns the company");
    let q = g.first("economy_event_queue").unwrap();
    assert_eq!(g.ids(q, "data").unwrap().len(), 3);
    // The text of the edited save reads back the same.
    let back = wts_save::game::GameSave::from_text(wts_save::from_text::to_document(&wts_save::text::to_text(&g.doc)).unwrap());
    assert_eq!(back.all("job_offer_data").len(), 3);
}
