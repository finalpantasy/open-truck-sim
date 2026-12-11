//! Mass and centre-of-mass rules against stored stock tables (spec `truck-physics-complete.md` 6.7, 11.2 to 11.7;
//! `mass-and-centre.md`).

use wts_drive::mass::*;
use wts_oracle::{check_table, TableRow};

type Out = Vec<(&'static str, f64)>;

// Kerb and axle columns shared by the kerb-sum and inertia-length tables.
fn kerb(r: &TableRow) -> Vec<f32> {
    ["k0", "k1", "k2", "k3"][..r.int("nk") as usize].iter().map(|c| r.get(c) as f32).collect()
}

fn kerb_sum(r: &TableRow) -> Out {
    let m = kerb_mass(&kerb(r), r.int("nw") as usize).map(|m| m as f64).unwrap_or(f64::NAN);
    vec![("kerb_mass", m)]
}

fn inertia_len(r: &TableRow) -> Out {
    let z = [r.get("z0") as f32, r.get("z1") as f32, r.get("z2") as f32, r.get("z3") as f32];
    // Wheel i sits at its axle's z; the length uses the first and last wheel.
    let wheels: Vec<f32> = (0..r.int("nw") as usize).map(|i| z[i / 2]).collect();
    vec![("L", inertia_length(&wheels) as f64)]
}

// 11.5: y of the centre of mass from the chassis value H, the stability t and the class token.
fn cog_height(r: &TableRow) -> Out {
    let k = k_cls_for_token(r.get("cls") as u64);
    vec![("y_cg", truck_y_cg(r.get("H") as f32, k, r.get("t") as f32) as f64), ("x_cg", 0.0), ("z_cg", 0.0)]
}

// 11.5: effective cog_height and weight distribution after load; the meaning of the `phys` column is not stated in the spec (0 = bullet is a guess).
fn cog_default(r: &TableRow) -> Out {
    let (h, wd) = load_cog_height(r.get("H") as f32, r.int("wd") as u8, r.int("powered") as usize, r.int("ptrl") == 1, r.int("phys") == 0);
    vec![("cog_height", h as f64), ("weight_distribution", wd as f64)]
}

// 11.6: trailer centre of mass.
fn trailer_cog(r: &TableRow) -> Out {
    let c = trailer_com(
        r.get("cargo") as f32,
        r.get("mmin") as f32,
        r.get("mmax") as f32,
        [r.get("ox0") as f32, r.get("oy0") as f32, r.get("oz0") as f32],
        [r.get("ox1") as f32, r.get("oy1") as f32, r.get("oz1") as f32],
        r.get("H") as f32,
        r.get("t") as f32,
    );
    vec![("x_cg", c[0] as f64), ("y_cg", c[1] as f64), ("z_cg", c[2] as f64)]
}

#[test]
fn mass_rules() {
    check_table("mass-and-centre", "mass-kerb-sum", kerb_sum, 0.0);
    check_table("parts-suspension-step", "mass-kerb-sum", kerb_sum, 0.0);
    check_table("mass-and-centre", "mass-inertia-length", inertia_len, 1e-5);
    check_table("mass-and-centre", "mass-cog-height", cog_height, 1e-5);
    check_table("mass-and-centre", "mass-class", cog_height, 1e-5);
    check_table("mass-and-centre", "mass-trailer-cog", trailer_cog, 1e-5);
}

#[test]
#[ignore = "reader question 12-10: which value of the phys column of mass-cog-default is the alternative (bullet) backend"]
fn mass_cog_default_backend() {
    check_table("mass-and-centre", "mass-cog-default", cog_default, 1e-6);
    check_table("parts-steering-drag-coupling", "mass-cog-default", cog_default, 1e-6);
    check_table("parts-suspension-step", "mass-cog-default", cog_default, 1e-6);
}
