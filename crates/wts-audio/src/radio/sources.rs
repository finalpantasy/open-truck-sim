//! Radio sources: music folder scan, `live_streams.sii`, offline radio units (radio.md section 3).
//! Pure parsers; the file scan goes through the `Fs` trait so tests use generated trees.

use std::path::{Path, PathBuf};

/// 3.4: one `live_streams.sii` line `URL|name|genre|language|bitrate`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveStream {
    pub url: String,
    pub name: String,
    pub genre: String,
    pub language: String,
    pub bitrate: i32,
}

/// 3.4: read `stream_data[]: "..."` lines (commented lines are skipped). Lines with fewer than a
/// URL and name are dropped; missing trailing fields stay empty; bitrate reads as an integer (0 if not).
/// "mms" URLs are not supported (3.4 warning) and are skipped.
pub fn parse_live_streams(text: &str) -> Vec<LiveStream> {
    let mut out = Vec::new();
    for line in text.lines() {
        let l = line.trim();
        if l.starts_with('#') || l.starts_with("//") {
            continue;
        }
        let Some(rest) = strip_array_key(l, "stream_data") else { continue };
        let Some(val) = quoted(rest) else { continue };
        let f: Vec<&str> = val.split('|').collect();
        if f.len() < 2 || f[0].trim().is_empty() {
            continue;
        }
        let url = f[0].trim();
        if url.to_ascii_lowercase().starts_with("mms:") {
            continue;
        }
        let get = |i: usize| f.get(i).map(|s| s.trim().to_string()).unwrap_or_default();
        out.push(LiveStream {
            url: url.to_string(),
            name: get(1),
            genre: get(2),
            language: get(3),
            bitrate: get(4).parse().unwrap_or(0),
        });
    }
    out
}

/// `key[]: "value"` or `key[0]: "value"`; returns text after the colon.
fn strip_array_key<'a>(l: &'a str, key: &str) -> Option<&'a str> {
    let r = l.strip_prefix(key)?;
    let r = r.strip_prefix('[')?;
    let close = r.find(']')?;
    let r = r[close + 1..].trim_start().strip_prefix(':')?;
    Some(r.trim())
}

fn quoted(s: &str) -> Option<&str> {
    let s = s.trim();
    let a = s.strip_prefix('"')?;
    let end = a.rfind('"')?;
    Some(&a[..end])
}

/// 3.6 station unit fields.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Station {
    pub id: String,
    pub genre: String,
    pub language: String,
    pub stream_safe: bool,
    pub history_fraction: f32,
    pub min_tracks_between_same_artist: i32,
    pub crossfade_ms: u32,
    pub miniplayer_img: String,
    pub miniplayer_title_pml: String,
}

/// 3.6 track unit fields.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Track {
    pub id: String,
    pub artist: String,
    pub cover_img: String,
    pub ufs_path: String,
}

/// Split a .sii text into (unit type, unit id, attributes).
fn units(text: &str) -> Vec<(String, String, Vec<(String, String)>)> {
    let mut out = Vec::new();
    let mut cur: Option<(String, String, Vec<(String, String)>)> = None;
    for line in text.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') || l.starts_with("//") {
            continue;
        }
        if let Some((ty, rest)) = l.split_once(':') {
            if rest.trim_end().ends_with('{') {
                if let Some(u) = cur.take() {
                    out.push(u);
                }
                let id = rest.trim_end().trim_end_matches('{').trim().to_string();
                cur = Some((ty.trim().to_string(), id, Vec::new()));
                continue;
            }
        }
        if l == "}" {
            if let Some(u) = cur.take() {
                out.push(u);
            }
            continue;
        }
        if let (Some(u), Some((k, v))) = (cur.as_mut(), l.split_once(':')) {
            let v = v.trim();
            let v = quoted(v).unwrap_or(v);
            u.2.push((k.trim().to_string(), v.to_string()));
        }
    }
    if let Some(u) = cur.take() {
        out.push(u);
    }
    out
}

fn attr<'a>(a: &'a [(String, String)], k: &str) -> &'a str {
    a.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str()).unwrap_or("")
}

/// 3.6: `offline_radio_station` units of `/offline_radio/offline_radio.sii`.
pub fn parse_stations(text: &str) -> Vec<Station> {
    units(text)
        .into_iter()
        .filter(|(t, _, _)| t == "offline_radio_station")
        .map(|(_, id, a)| Station {
            id,
            genre: attr(&a, "genre").into(),
            language: attr(&a, "language").into(),
            stream_safe: matches!(attr(&a, "stream_safe"), "true" | "1"),
            history_fraction: attr(&a, "recently_played_history_size_fraction").parse().unwrap_or(0.0),
            min_tracks_between_same_artist: attr(&a, "min_num_tracks_between_same_artist").parse().unwrap_or(0),
            crossfade_ms: attr(&a, "music_crossfade_duration_ms").parse().unwrap_or(0),
            miniplayer_img: attr(&a, "miniplayer_img").into(),
            miniplayer_title_pml: attr(&a, "miniplayer_title_pml").into(),
        })
        .collect()
}

/// 3.6: `offline_radio_track` units of `<station>/tracks.sii`. A track without `ufs_path` is dropped.
pub fn parse_tracks(text: &str) -> Vec<Track> {
    units(text)
        .into_iter()
        .filter(|(t, _, _)| t == "offline_radio_track")
        .map(|(_, id, a)| Track {
            id,
            artist: attr(&a, "artist").into(),
            cover_img: attr(&a, "cover_img").into(),
            ufs_path: attr(&a, "ufs_path").into(),
        })
        .filter(|t| !t.ufs_path.is_empty())
        .collect()
}

/// 3.6: station lookup; None logs "No station found".
pub fn find_station<'a>(stations: &'a [Station], id: &str) -> Option<&'a Station> {
    stations.iter().find(|s| s.id == id)
}

/// 3.2: extension list from `g_stream_exts` (semicolon list, lower-cased).
pub fn parse_exts(s: &str) -> Vec<String> {
    s.split(';').map(|e| e.trim().to_ascii_lowercase()).filter(|e| !e.is_empty()).collect()
}

/// 3.2: extension match, case-insensitive.
pub fn ext_matches(name: &str, exts: &[String]) -> bool {
    let low = name.to_ascii_lowercase();
    exts.iter().any(|e| low.ends_with(e.as_str()))
}

/// One directory entry.
#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub is_dir: bool,
}

/// File access for the scan.
pub trait Fs {
    fn list(&self, dir: &Path) -> Vec<Entry>;
    fn is_dir(&self, p: &Path) -> bool;
    fn read(&self, p: &Path) -> Option<Vec<u8>>;
}

/// Real file system.
pub struct RealFs;
impl Fs for RealFs {
    fn list(&self, dir: &Path) -> Vec<Entry> {
        let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
        let mut v: Vec<Entry> = rd
            .flatten()
            .map(|e| Entry { name: e.file_name().to_string_lossy().into_owned(), is_dir: e.path().is_dir() })
            .collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        v
    }
    fn is_dir(&self, p: &Path) -> bool {
        p.is_dir()
    }
    fn read(&self, p: &Path) -> Option<Vec<u8>> {
        std::fs::read(p).ok()
    }
}

/// 3.2: target of a Windows shortcut (ShellLink LocalBasePath), None when not readable.
pub fn parse_lnk_target(b: &[u8]) -> Option<String> {
    let u32at = |o: usize| b.get(o..o + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]) as usize);
    if u32at(0)? != 0x4C {
        return None;
    }
    let flags = u32at(0x14)?;
    let mut o = 0x4C;
    if flags & 1 != 0 {
        let sz = b.get(o..o + 2).map(|s| u16::from_le_bytes([s[0], s[1]]) as usize)?;
        o += 2 + sz;
    }
    if flags & 2 == 0 {
        return None;
    }
    let info = o;
    let lflags = u32at(info + 8)?;
    if lflags & 1 == 0 {
        return None;
    }
    let base = info + u32at(info + 16)?;
    let end = b.get(base..)?.iter().position(|&c| c == 0)?;
    let mut s = String::from_utf8_lossy(&b[base..base + end]).into_owned();
    // CommonPathSuffix
    let suf_off = u32at(info + 24)?;
    if suf_off != 0 {
        let so = info + suf_off;
        if let Some(e) = b.get(so..).and_then(|x| x.iter().position(|&c| c == 0)) {
            let suf = String::from_utf8_lossy(&b[so..so + e]).into_owned();
            if !suf.is_empty() {
                if !s.ends_with('\\') && !s.ends_with('/') {
                    s.push('\\');
                }
                s.push_str(&suf);
            }
        }
    }
    Some(s)
}

/// 3.2: scan the music folder: files with a listed extension, `.lnk` followed to a file or a folder
/// (recursed), subfolders recursed. Scan order is directory order (entries sorted by name).
/// Link depth is capped so link loops end.
pub fn scan_music(fs: &dyn Fs, root: &Path, exts: &[String]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    scan_dir(fs, root, exts, 0, &mut out);
    out
}

const MAX_DEPTH: usize = 16;

fn scan_dir(fs: &dyn Fs, dir: &Path, exts: &[String], depth: usize, out: &mut Vec<PathBuf>) {
    if depth > MAX_DEPTH {
        return;
    }
    for e in fs.list(dir) {
        let p = dir.join(&e.name);
        if e.is_dir {
            scan_dir(fs, &p, exts, depth + 1, out);
        } else if e.name.to_ascii_lowercase().ends_with(".lnk") {
            let Some(t) = fs.read(&p).and_then(|b| parse_lnk_target(&b)) else { continue };
            let t = PathBuf::from(t);
            if fs.is_dir(&t) {
                scan_dir(fs, &t, exts, depth + 1, out);
            } else if ext_matches(&t.to_string_lossy(), exts) {
                out.push(t);
            }
        } else if ext_matches(&e.name, exts) {
            out.push(p);
        }
    }
}

/// 3.3: shuffled play order (a fresh draw each time shuffle is switched on). `seed` drives a small
/// xorshift so the result is testable. Always a permutation of 0..n.
pub fn shuffle_order(n: usize, seed: u64) -> Vec<usize> {
    let mut v: Vec<usize> = (0..n).collect();
    let mut s = seed | 1;
    for i in (1..n).rev() {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        v.swap(i, (s % (i as u64 + 1)) as usize);
    }
    v
}

/// 3.3: play order for the current shuffle bit.
pub fn music_order(n: usize, shuffle: bool, seed: u64) -> Vec<usize> {
    if shuffle { shuffle_order(n, seed) } else { (0..n).collect() }
}

/// 3.1: music folder under the home.
pub fn music_dir(home: &Path) -> PathBuf {
    home.join("music")
}
/// 3.4: streams file under the home.
pub fn live_streams_path(home: &Path) -> PathBuf {
    home.join("live_streams.sii")
}
/// 3.7: saved game-radio state file under the home.
pub fn offline_radio_saved_path(home: &Path) -> PathBuf {
    home.join("offline_radio.sii")
}
