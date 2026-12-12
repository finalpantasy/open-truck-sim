//! Offline dome projection check. Run with GAME_DIR [U V ...] in model UV space.
//! For a stationary camera before and after a turn, use GAME_DIR --turn FRACTION
//! followed by groups of six numbers (before U V, turned U V, after U V) at
//! matching pixels. FRACTION is elapsed time to the turn divided by total time.
//! Source: the player's skybox model via wts-formats, sky-weather.md (Dome UV check).
use anyhow::{Context, Result, ensure};
use glam::{DVec2, DVec3};
use wts_formats::{
    model::{Model, Piece},
    token_text,
    vfs::Vfs,
};

// Interpolate positions before normalizing. The dome has varying radii and
// duplicated seam vertices, so a linear polar angle cannot invert this map.
fn direction(piece: &Piece, uv: DVec2) -> Option<DVec3> {
    for face in piece.indices.chunks_exact(3) {
        let [i, j, k] = [face[0], face[1], face[2]].map(|n| n as usize);
        let [a, b, c] = [i, j, k].map(|n| DVec2::from(piece.uvs[n].map(f64::from)));
        let det = (b - a).perp_dot(c - a);
        if det == 0.0 {
            continue;
        }
        let y = (uv - a).perp_dot(c - a) / det;
        let z = (b - a).perp_dot(uv - a) / det;
        let x = 1.0 - y - z;
        if x.min(y).min(z) >= -f64::EPSILON * 8.0 {
            let [p, q, r] = [i, j, k].map(|n| DVec3::from(piece.positions[n].map(f64::from)));
            return (p * x + q * y + r * z).try_normalize();
        }
    }
    None
}

fn delta(a: DVec3, b: DVec3) -> Result<f64> {
    let a = DVec2::new(a.x, a.z)
        .try_normalize()
        .context("undefined starting azimuth")?;
    let b = DVec2::new(b.x, b.z)
        .try_normalize()
        .context("undefined ending azimuth")?;
    Ok(a.perp_dot(b).atan2(a.dot(b)).to_degrees())
}

// Each angular displacement must be less than half a turn. Use the return
// capture to estimate linear sky motion, never to change the measured angle.
fn turn(piece: &Piece, fraction: f64, values: &[f64]) -> Result<()> {
    ensure!(
        fraction > 0.0 && fraction < 1.0,
        "turn must fall between captures"
    );
    ensure!(
        !values.is_empty() && values.len() % 6 == 0,
        "expected UV triplets"
    );
    let mut raw = 0.0;
    let mut drift = 0.0;
    for row in values.chunks_exact(6) {
        let ray =
            |i: usize| direction(piece, DVec2::new(row[i], row[i + 1])).context("unmapped dome UV");
        let start = ray(0)?;
        raw += delta(start, ray(2)?)?;
        drift += delta(start, ray(4)?)?;
    }
    let count = values.len() / 6;
    raw /= count as f64;
    drift /= count as f64;
    println!(
        "pixels={count} raw_deg={raw:.6} return_deg={drift:.6} estimated_turn_deg={:.6}",
        raw - fraction * drift
    );
    Ok(())
}

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let game = args.next().context("expected GAME_DIR [U V ...]")?;
    let mut args = args.peekable();
    let vfs = Vfs::open(std::path::Path::new(&game))?;
    let model = Model::load(&vfs, "asset/skybox/skybox.pmd")?;
    let piece = model
        .pieces
        .iter()
        .find(|p| {
            model
                .part_names
                .get(p.part)
                .is_some_and(|&id| token_text(id) == "sky")
        })
        .context("missing sky part")?;
    ensure!(
        !piece.positions.is_empty() && piece.positions.len() == piece.uvs.len(),
        "missing dome UVs"
    );
    ensure!(
        piece
            .indices
            .iter()
            .all(|&i| (i as usize) < piece.positions.len()),
        "bad dome index"
    );
    ensure!(
        !piece.indices.is_empty() && piece.indices.len() % 3 == 0,
        "incomplete dome faces"
    );
    // At each UV centroid, the point on the mesh is the mean of the three
    // positions. Report collapsed UVs separately since they have no inverse.
    let mut checked = 0;
    let mut collapsed = 0;
    let mut max_angle = 0.0_f64;
    for face in piece.indices.chunks_exact(3) {
        let ids = [face[0], face[1], face[2]].map(|i| i as usize);
        let [a, b, c] = ids.map(|n| DVec2::from(piece.uvs[n].map(f64::from)));
        if (b - a).perp_dot(c - a) == 0.0 {
            collapsed += 1;
            continue;
        }
        let [p, q, r] = ids.map(|n| DVec3::from(piece.positions[n].map(f64::from)));
        let expected = (p + q + r).try_normalize().context("zero centroid")?;
        let actual = direction(piece, (a + b + c) / 3.0).context("unmapped centroid")?;
        let radians = actual.cross(expected).length().atan2(actual.dot(expected));
        max_angle = max_angle.max(radians.to_degrees());
        checked += 1;
    }
    println!(
        "centroids={checked} collapsed={collapsed} peak angular error={max_angle:.3e} degrees"
    );
    let mut peak = 0.0_f64;
    let mut sum = 0.0;
    for (&p, &[_, v]) in piece.positions.iter().zip(&piece.uvs) {
        let ray = DVec3::from(p.map(f64::from))
            .try_normalize()
            .context("zero radius")?;
        // Mirror the approximation in common.glsl::sky_radiance for comparison.
        let linear = (ray.y.clamp(-1.0, 1.0).acos() / (std::f64::consts::FRAC_PI_2 + 0.029))
            .clamp(0.001, 0.999);
        let error = (linear - f64::from(v)).abs();
        peak = peak.max(error);
        sum += error;
    }
    println!(
        "vertices={} absolute V error mean={:.7} peak={peak:.7}",
        piece.positions.len(),
        sum / piece.positions.len() as f64
    );
    if args.next_if(|s| s == "--turn").is_some() {
        let fraction = args
            .next()
            .context("missing time fraction")?
            .to_string_lossy()
            .parse()?;
        let values = args
            .map(|s| s.to_string_lossy().parse())
            .collect::<Result<Vec<f64>, _>>()?;
        ensure!(values.iter().all(|v| v.is_finite()), "nonfinite UV");
        return turn(piece, fraction, &values);
    }
    while let Some(u) = args.next() {
        let v = args.next().context("missing V")?;
        let uv = DVec2::new(u.to_string_lossy().parse()?, v.to_string_lossy().parse()?);
        ensure!(uv.is_finite(), "nonfinite UV");
        match direction(piece, uv) {
            Some(ray) => println!("{uv} -> {ray:.7}"),
            None => println!("{uv} outside dome UV triangles"),
        }
    }
    Ok(())
}

#[test]
fn signed_azimuth_wraps_at_the_seam_and_rejects_vertical_rays() {
    let a = DVec3::new(-1., 0., 1.);
    let b = DVec3::new(-1., 0., -1.);
    assert_eq!(delta(a, b).unwrap(), 90.);
    assert_eq!(delta(b, a).unwrap(), -90.);
    assert!(delta(a, DVec3::Y).is_err());
}

#[test]
fn interpolates_before_normalizing_and_skips_collapsed_faces() {
    let piece = Piece {
        positions: vec![[2., 0., 0.], [0., 1., 0.], [0., 0., 1.]],
        uvs: vec![[0., 0.], [1., 0.], [0., 1.]],
        indices: vec![0, 0, 2, 0, 2, 1],
        ..Default::default()
    };
    let expected = DVec3::new(1., 0.25, 0.25).normalize();
    assert_eq!(direction(&piece, DVec2::splat(0.25)), Some(expected));
    assert_eq!(direction(&piece, DVec2::ONE), None);
}
