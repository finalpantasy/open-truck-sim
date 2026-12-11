//! Comparison of our graph with stock's mode-0 build trace (`g_gps_debug_graph 1`): one
//! "mode 0 connection ... shared ITEM flags F initial dist L" line per edge, then flag lines, "speed
//! class", "heuristic driving time t heuristic fastest time tf", "result COST time_class HEX". Edges the
//! trace marks "connection disabled" are not edges.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::{BufRead, BufReader};
use std::path::Path;

use super::{GEdge, GpsGraph, ekind};

/// Flag lines of a dumped edge.
pub mod dflag {
    pub const SLOW: u32 = 1;
    pub const CITY: u32 = 2;
    pub const NARROW: u32 = 4;
    pub const SEMAPHORE: u32 = 8;
    pub const STOP: u32 = 16;
    pub const OWN: u32 = 32;
    pub const OPP: u32 = 64;
    pub const ROUNDABOUT: u32 = 128;
    pub const AVOID: u32 = 256;
    pub const SPECIAL: u32 = 512;
    pub const FERRY_FERRY: u32 = 1024;
    pub const LAND_FERRY: u32 = 2048;
    pub const NOT_IN_UI: u32 = 4096;
    pub const DISABLED: u32 = 8192;
    pub const SECRET: u32 = 16384;
}

/// One dumped connection.
#[derive(Debug, Clone, Default)]
pub struct DumpEdge {
    pub from: (u64, u16),
    pub from_pos: [f64; 3],
    pub to: (u64, u16),
    pub to_pos: [f64; 3],
    pub shared: u64,
    pub log_flags: u32,
    pub l: f32,
    pub flags: u32,
    pub class: String,
    pub t: f32,
    pub tf: f32,
    pub cost: f32,
    /// Line number of the connection line (1-based).
    pub line: usize,
}

fn hex(s: &str) -> Option<u64> {
    u64::from_str_radix(s.trim_start_matches("0x"), 16).ok()
}

fn pos(s: &str) -> Option<[f64; 3]> {
    let mut it = s.split(';').map(|v| v.parse::<f64>().ok());
    Some([it.next()??, it.next()??, it.next()??])
}

/// Parses "node 0x.. at p" or "kdop 0x.. vnode N at p" from a word list; returns the end and the rest.
fn end<'a>(w: &'a [&'a str]) -> Option<((u64, u16), [f64; 3], &'a [&'a str])> {
    match *w.first()? {
        "node" => Some(((hex(w.get(1)?)?, u16::MAX), pos(w.get(3)?)?, &w[4..])),
        "kdop" => Some(((hex(w.get(1)?)?, w.get(3)?.parse().ok()?), pos(w.get(5)?)?, &w[6..])),
        _ => None,
    }
}

/// Parses one connection line (the part after "[nav] mode 0 connection ").
pub fn parse_connection(rest: &str) -> Option<DumpEdge> {
    let w: Vec<&str> = rest.split_whitespace().collect();
    let (from, from_pos, r) = end(&w)?;
    if r.first()? != &"=>" {
        return None;
    }
    let (to, to_pos, r) = end(&r[1..])?;
    // shared X flags F initial dist L
    if r.len() < 7 || r[0] != "shared" || r[2] != "flags" {
        return None;
    }
    Some(DumpEdge { from, from_pos, to, to_pos, shared: hex(r[1])?, log_flags: r[3].parse().ok()?, l: r[6].parse().ok()?, ..Default::default() })
}

/// Reads the trace; disabled connections are kept with [`dflag::DISABLED`].
pub fn parse_navgen(path: &Path) -> std::io::Result<Vec<DumpEdge>> {
    let file = std::fs::File::open(path)?;
    let mut r = BufReader::with_capacity(1 << 20, file);
    let mut out: Vec<DumpEdge> = Vec::new();
    let mut cur: Option<DumpEdge> = None;
    let mut buf = Vec::new();
    let mut line_no = 0usize;
    loop {
        buf.clear();
        if r.read_until(b'\n', &mut buf)? == 0 {
            break;
        }
        line_no += 1;
        let line = String::from_utf8_lossy(&buf);
        let Some(i) = line.find("[nav] ") else { continue };
        let msg = line[i + 6..].trim_end();
        if let Some(rest) = msg.strip_prefix("mode 0 connection ") {
            if let Some(e) = cur.take() {
                out.push(e);
            }
            cur = parse_connection(rest).map(|mut e| {
                e.line = line_no;
                e
            });
            continue;
        }
        if msg.starts_with("mode 0 uturn check") {
            if let Some(e) = cur.take() {
                out.push(e);
            }
            continue;
        }
        let Some(e) = cur.as_mut() else { continue };
        let f = match msg {
            "is slow time" => dflag::SLOW,
            "is in city" => dflag::CITY,
            "is narrow road" => dflag::NARROW,
            "is semaphore" => dflag::SEMAPHORE,
            "is stop sign" => dflag::STOP,
            "is own side turn" => dflag::OWN,
            "is oposite side turn" => dflag::OPP,
            "is roundabout prefab" => dflag::ROUNDABOUT,
            "is gps avoid road" | "is gps avoid prefab" => dflag::AVOID,
            "is special purpose prefab" => dflag::SPECIAL,
            "is ferry to ferry" => dflag::FERRY_FERRY,
            "is connection to or from ferry" => dflag::LAND_FERRY,
            "is not in ui" => dflag::NOT_IN_UI,
            "is secret" => dflag::SECRET,
            "connection disabled" => dflag::DISABLED,
            _ => 0,
        };
        e.flags |= f;
        if let Some(c) = msg.strip_prefix("speed class ") {
            e.class = c.to_string();
        } else if let Some(t) = msg.strip_prefix("heuristic driving time ") {
            let v: Vec<&str> = t.split_whitespace().collect();
            e.t = v.first().and_then(|x| x.parse().ok()).unwrap_or(0.0);
            e.tf = v.last().and_then(|x| x.parse().ok()).unwrap_or(0.0);
        } else if let Some(c) = msg.strip_prefix("result ") {
            e.cost = c.split_whitespace().next().and_then(|x| x.parse().ok()).unwrap_or(0.0);
        }
    }
    if let Some(e) = cur.take() {
        out.push(e);
    }
    Ok(out)
}

/// Our flag bits in the dump's terms.
pub fn our_dflags(e: &GEdge) -> u32 {
    use super::flag as f;
    let mut d = 0;
    for (a, b) in [
        (f::SLOW, dflag::SLOW),
        (f::CITY, dflag::CITY),
        (f::NARROW, dflag::NARROW),
        (f::SEMAPHORE, dflag::SEMAPHORE),
        (f::STOP, dflag::STOP),
        (f::OWN_TURN, dflag::OWN),
        (f::OPP_TURN, dflag::OPP),
        (f::ROUNDABOUT, dflag::ROUNDABOUT),
        (f::GPS_AVOID, dflag::AVOID),
        (f::SPECIAL, dflag::SPECIAL),
    ] {
        if e.flags & a != 0 {
            d |= b;
        }
    }
    match e.kind {
        ekind::FERRY => d | dflag::FERRY_FERRY,
        ekind::LAND_FERRY => d | dflag::LAND_FERRY,
        _ => d,
    }
}

/// Result of [`compare`].
#[derive(Debug, Default)]
pub struct Report {
    pub worst: String,
    pub dump_edges: usize,
    pub disabled: usize,
    pub matched: usize,
    pub within: usize,
    pub cost_mismatch: usize,
    pub missing_from_node: usize,
    pub missing_to_node: usize,
    pub missing_edge: usize,
    pub extra: usize,
    pub extra_by_kind: [usize; 5],
    pub missing_by_kind: HashMap<String, usize>,
    pub l_mismatch: usize,
    pub flag_mismatch: usize,
    pub pos_mismatch: usize,
    pub max_cost_error: f64,
    pub text: String,
}

/// The tolerance of spec section 4 / 12 item 1.
pub const TOLERANCE: f64 = 0.008;

fn kind_name(d: &DumpEdge) -> String {
    let k = |e: &(u64, u16)| if e.1 == u16::MAX { "node" } else { "kdop" };
    let tag = if d.flags & dflag::FERRY_FERRY != 0 {
        "ferry"
    } else if d.flags & dflag::LAND_FERRY != 0 {
        "landferry"
    } else if d.class == "unknown" {
        "prefab"
    } else {
        "road"
    };
    format!("{}-{}-{tag}", k(&d.from), k(&d.to))
}

/// Matches every enabled dump edge to our edge (from node, to node, item uid) and compares (gps-complete 14.5, the full-dump check).
pub fn compare(g: &GpsGraph, dump: &[DumpEdge], examples: usize) -> Report {
    let mut r = Report::default();
    let mut used = vec![false; g.edges.len()];
    let mut groups: HashMap<String, (usize, String)> = HashMap::new();
    let mut diag = [[0usize; 6]; 3];
    let mut shown: HashMap<&'static str, usize> = HashMap::new();
    let mut show = |r: &mut Report, what: &'static str, s: String| {
        let n = shown.entry(what).or_insert(0);
        if *n < examples {
            *n += 1;
            let _ = writeln!(r.text, "{what}: {s}");
        }
    };
    for d in dump {
        if d.flags & dflag::DISABLED != 0 {
            r.disabled += 1;
            continue;
        }
        r.dump_edges += 1;
        let (Some(a), Some(b)) = (g.find_node(d.from.0, d.from.1), g.find_node(d.to.0, d.to.1)) else {
            if g.find_node(d.from.0, d.from.1).is_none() {
                r.missing_from_node += 1;
                show(&mut r, "missing from node", format!("line {} {:#x}/{} {:?} → {:#x}/{} item {:#x}", d.line, d.from.0, d.from.1, d.from_pos, d.to.0, d.to.1, d.shared));
            } else {
                r.missing_to_node += 1;
                show(&mut r, "missing to node", format!("line {} {:#x}/{} → {:#x}/{} {:?} item {:#x}", d.line, d.from.0, d.from.1, d.to.0, d.to.1, d.to_pos, d.shared));
            }
            *r.missing_by_kind.entry(kind_name(d)).or_insert(0) += 1;
            continue;
        };
        for (n, p) in [(a, d.from_pos), (b, d.to_pos)] {
            let q = g.node_pos(n);
            if (0..3).any(|k| (q[k] - p[k]).abs() > 0.002) {
                r.pos_mismatch += 1;
                show(&mut r, "position", format!("line {} node {:#x}/{} dump {:?} ours {:?}", d.line, g.nodes[n as usize].uid, g.nodes[n as usize].vnode, p, q));
            }
        }
        let mut best: Option<(f64, u32)> = None;
        for s in GpsGraph::states_of(a) {
            let base = g.edge_base(s);
            for (k, e) in g.edges_from(s).iter().enumerate() {
                if GpsGraph::node_of(e.to) != b || e.kind == ekind::UTURN {
                    continue;
                }
                let uid = if e.kind == ekind::FERRY || e.kind == ekind::LAND_FERRY { 0 } else { g.item_uid(e.item) };
                if uid != d.shared {
                    continue;
                }
                let idx = base + k as u32;
                if used[idx as usize] && best.is_some() {
                    continue;
                }
                let err = (f64::from(e.cost) - f64::from(d.cost)).abs();
                if best.is_none_or(|(be, _)| err < be) {
                    best = Some((err, idx));
                }
            }
        }
        let Some((err, idx)) = best else {
            r.missing_edge += 1;
            *r.missing_by_kind.entry(kind_name(d)).or_insert(0) += 1;
            show(&mut r, "missing edge", format!("line {} {:#x}/{} → {:#x}/{} item {:#x} L {} cost {}", d.line, d.from.0, d.from.1, d.to.0, d.to.1, d.shared, d.l, d.cost));
            continue;
        };
        used[idx as usize] = true;
        r.matched += 1;
        let e = &g.edges[idx as usize];
        {
            let dc = (0..3).map(|k| (d.to_pos[k] - d.from_pos[k]).powi(2)).sum::<f64>().sqrt();
            let k = usize::from(e.kind.min(2));
            if (dc - f64::from(d.l)).abs() < 2e-4 {
                diag[k][0] += 1;
                if (f64::from(e.l) - f64::from(d.l)).abs() < 2e-4 { diag[k][1] += 1; }
            } else if f64::from(d.l) > dc {
                diag[k][2] += 1;
                if (f64::from(e.s) - f64::from(d.l)).abs() < 2e-4 { diag[k][3] += 1; }
                else if (f64::from(e.s) - f64::from(d.l)).abs() < 1e-2 { diag[k][4] += 1; }
            } else {
                diag[k][5] += 1;
            }
        }
        if err > r.max_cost_error {
            r.worst = format!("line {} kind {} item {:#x} dump L {} t {} cost {} flags {:#x} | ours L {} t {} cost {} flags {:#x} tc {}", d.line, e.kind, d.shared, d.l, d.t, d.cost, d.flags, e.l, e.t, e.cost, e.flags, e.tc);
        }
        r.max_cost_error = r.max_cost_error.max(err);
        if (f64::from(e.l) - f64::from(d.l)).abs() > 1e-3 {
            r.l_mismatch += 1;
            show(&mut r, "L", format!("line {} kind {} item {:#x} dump L {} ours L {} S {} (from {:#x}/{} to {:#x}/{})", d.line, e.kind, d.shared, d.l, e.l, e.s, d.from.0, d.from.1, d.to.0, d.to.1));
        }
        let ours = our_dflags(e);
        let theirs = d.flags & !(dflag::NOT_IN_UI | dflag::SECRET);
        if ours != theirs {
            r.flag_mismatch += 1;
            show(&mut r, "flags", format!("line {} kind {} item {:#x} dump {:#x} ours {:#x}", d.line, e.kind, d.shared, theirs, ours));
        }
        if err <= TOLERANCE {
            r.within += 1;
        } else {
            r.cost_mismatch += 1;
            let key = format!("kind {} dclass {} ours class {} dflags {:#x} tc {}", e.kind, d.class, e.class, d.flags, e.tc);
            let ent = groups.entry(key).or_insert((0, String::new()));
            ent.0 += 1;
            if ent.1.is_empty() {
                ent.1 = format!("line {} item {:#x} dump L {} t {} tf {} cost {} | ours L {} t {} cost {} country {}", d.line, d.shared, d.l, d.t, d.tf, d.cost, e.l, e.t, e.cost, e.country);
            }
            show(&mut r, "cost", format!("line {} kind {} item {:#x} class {} dump L {} t {} tf {} cost {} | ours L {} t {} cost {} flags {:#x} dflags {:#x} country {} tc {}", d.line, e.kind, d.shared, d.class, d.l, d.t, d.tf, d.cost, e.l, e.t, e.cost, e.flags, d.flags, e.country, e.tc));
        }
    }
    let _ = writeln!(r.text, "worst cost edge: {}", r.worst);
    let _ = writeln!(r.text, "L diagnostics per kind (road, prefab, ferry): [L = dump chord, ours also, L > dump chord, our S within 2e-4, our S within 1e-2, L < dump chord]: {diag:?}");
    let mut gl: Vec<_> = groups.into_iter().collect();
    gl.sort_by(|a, b| b.1.0.cmp(&a.1.0));
    for (k, (n, ex)) in gl.iter().take(40) {
        let _ = writeln!(r.text, "cost group {n}: {k} e.g. {ex}");
    }
    for (i, e) in g.edges.iter().enumerate() {
        if !used[i] && e.kind != ekind::UTURN {
            r.extra += 1;
            r.extra_by_kind[usize::from(e.kind)] += 1;
            let (fu, tu) = (g.node_uid(GpsGraph::node_of(e.from)), g.node_uid(GpsGraph::node_of(e.to)));
            show(&mut r, "extra", format!("kind {} {:#x}/{} → {:#x}/{} item {:#x} L {} cost {}", e.kind, fu.0, fu.1, tu.0, tu.1, g.item_uid(e.item), e.l, e.cost));
        }
    }
    let _ = writeln!(
        r.text,
        "dump edges {} (disabled {}), matched {}, within {TOLERANCE}: {}, cost off {}, max error {:.4}; missing: from node {}, to node {}, edge {} {:?}; extra {} by kind {:?}; L off {}, flags off {}, positions off {}",
        r.dump_edges, r.disabled, r.matched, r.within, r.cost_mismatch, r.max_cost_error, r.missing_from_node, r.missing_to_node, r.missing_edge, r.missing_by_kind, r.extra, r.extra_by_kind, r.l_mismatch, r.flag_mismatch, r.pos_mismatch
    );
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn s2_4_parse_dump_connection_line() {
        let e = parse_connection("node 0x5D3F0F840781D2EA at -3473.605469;25.000000;-30128.187500 => kdop 0x5D3F0F8052819C08 vnode 3 at -3475.855469;25.000000;-30126.142578 shared 0x5D3F0F8052819C08 flags 0 initial dist 3.041743").unwrap();
        assert_eq!(e.from, (0x5D3F0F840781D2EA, u16::MAX));
        assert_eq!(e.to, (0x5D3F0F8052819C08, 3));
        assert_eq!(e.shared, 0x5D3F0F8052819C08);
        assert_eq!(e.to_pos, [-3475.855469, 25.0, -30126.142578]);
        assert!((e.l - 3.041743).abs() < 1e-6);
    }
}
