//! A published market is written into the career save and read back slot for slot.
use wts_save::first::{game, CareerStart, FirstJob};
use wts_save::game::Placement;
use wts_save::market_units::{company_check_hash, current_for, publish, taken, CompanyUnit, MarketSave, OfferUnit};
use wts_save::text::parse_id;

fn start() -> CareerStart {
    let at = Placement { pos: [0.0; 3], rot: [1.0, 0.0, 0.0, 0.0] };
    CareerStart { hq_city: "bakersfield".into(), money: 1500, locked_screens: vec![], game_time: 600, truck: "kenworth.w900".into(), truck_at: at, trailer: None, job: None, face: 10, garages: vec![], driver_pool: vec![], used: None, relations: [0; 20] }
}

fn unit(id: &str, slots: usize) -> CompanyUnit {
    CompanyUnit { id: id.into(), offers: vec![None; slots], due: vec![700; slots], seeds: vec![1; slots], state: 0, discovered: true, check_count: 3 }
}

#[test]
fn market_slots_events_and_taken_survive_the_save() {
    let offer = OfferUnit { target: "pic_mkt.garden_city".into(), expiration: 705, urgency: 1, km: 66, ferry_time: 0, ferry_price: 0, cargo: "cargo.flour".into(), company_truck: "westernstar_49x_s72".into(), trailer_variant: "trailer.scs_dry53f".into(), trailer_definition: "trailer_def.scs.box.single_53f.dryvan".into(), units: 22 };
    publish("rt1", MarketSave { owner: String::new(), companies: vec![CompanyUnit { id: "gld_frm.dodge_city".into(), offers: vec![Some(offer), None], due: vec![705, 650], seeds: vec![1162, 1459], state: 0, discovered: true, check_count: 2 }] });
    let write = || {
        let mut g = game(&start()).expect("save");
        assert!(g.set_market(&current_for("rt1").unwrap()).unwrap());
        g
    };
    let g = write();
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
    let g = write();
    let cb = g.block_of(&parse_id("company.volatile.gld_frm.dodge_city").unwrap()).unwrap();
    let ob = g.block_of(&g.ids(cb, "job_offer").unwrap()[0]).unwrap();
    assert_eq!(g.text(ob, "target").unwrap(), "");
    assert_eq!(g.all("economy_event").len(), 2);
}

#[test]
fn set_market_fills_a_first_style_save_and_reloads() {
    let mut g = game(&start()).unwrap();
    let before = g.all("company").len();
    let mut u = unit("gld_frm.dodge_city", 3);
    u.due = vec![700, 710, 720];
    u.state = 1;
    u.discovered = false;
    let m = MarketSave { owner: String::new(), companies: vec![u] };
    assert!(g.set_market(&m).unwrap());
    assert_eq!(g.all("company").len(), 1, "was {before}");
    assert_eq!(g.all("economy_event").len(), 3);
    let eco = g.first("economy").unwrap();
    assert_eq!(g.ids(eco, "companies").unwrap().len(), 1, "the economy owns the company");
    assert_eq!(g.text(eco, "company_check_hash").unwrap(), company_check_hash(&m.companies).to_string(), "the hash is computed from the written list");
    let q = g.first("economy_event_queue").unwrap();
    assert_eq!(g.ids(q, "data").unwrap().len(), 3);
    // The text of the edited save reads back the same.
    let back = wts_save::game::GameSave::from_text(wts_save::from_text::to_document(&wts_save::text::to_text(&g.doc)).unwrap());
    assert_eq!(back.all("job_offer_data").len(), 3);
}

/// Finding 1: the published market belongs to one profile; another profile's save never gets it.
#[test]
fn a_published_market_is_returned_to_its_own_profile_only() {
    publish("profile-a", MarketSave { owner: String::new(), companies: vec![unit("gld_frm.dodge_city", 1)] });
    assert!(current_for("profile-a").is_some());
    assert!(current_for("profile-b").is_none(), "another profile must not receive it");
    publish("profile-b", MarketSave { owner: String::new(), companies: vec![unit("pic_mkt.garden_city", 1)] });
    assert!(current_for("profile-a").is_none());
}

/// Finding 1: a market missing a company the save points at is refused, never written with a dangling ref.
#[test]
fn set_market_refuses_a_market_missing_the_jobs_company() {
    let at = Placement { pos: [1.0, 0.0, 1.0], rot: [1.0, 0.0, 0.0, 0.0] };
    let job = FirstJob { cargo: "big_tyres".into(), source: ("bit_rd_wrk".into(), "bakersfield".into()), target: ("ai_car_whs".into(), "bakersfield".into()), cargo_kg: 1000.0, planned_km: 1, target_at: [5.0, 0.0, 5.0] };
    let mut s = start();
    s.job = Some(job);
    s.trailer = Some(("lodeking.renow_drop".into(), at, true));
    let mut g = game(&s).unwrap();
    let only_source = MarketSave { owner: String::new(), companies: vec![unit("bit_rd_wrk.bakersfield", 1)] };
    let e = g.set_market(&only_source).expect_err("the target company is missing");
    assert!(e.to_string().contains("company.volatile.ai_car_whs.bakersfield"), "{e}");
    let both = MarketSave { owner: String::new(), companies: vec![unit("ai_car_whs.bakersfield", 1), unit("bit_rd_wrk.bakersfield", 1)] };
    assert!(g.set_market(&both).unwrap());
}

/// Finding 2: the hash follows the written list (and its order) and the per-company spawn count.
#[test]
fn the_company_hash_follows_the_list() {
    let a = vec![unit("gld_frm.dodge_city", 1), unit("pic_mkt.garden_city", 1)];
    let mut b = a.clone();
    b.reverse();
    let mut c = a.clone();
    c[0].check_count = 4;
    let h = company_check_hash(&a);
    assert_ne!(h, company_check_hash(&b), "order matters");
    assert_ne!(h, company_check_hash(&c), "the count matters");
    assert_eq!(h, company_check_hash(&a.clone()));
}
