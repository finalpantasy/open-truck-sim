//! `.mat` materials: an effect name, named texture slots and numeric
//! attributes. Both the current block layout and the older flat layout are
//! read:
//!
//! ```text
//! effect : "eut2.dif.spec" {              material : "eut2.dif.spec" {
//!     diffuse : { 1.0 , 1.0 , 1.0 }           texture : "a.tobj"
//!     texture : "texture_base" {              texture_name : "texture_base"
//!         source : "a.tobj"                   texture[1] : "b.tobj"
//!     }                                       texture_name[1] : "texture_over"
//! }                                       }
//! ```
//!
//! Source (public): the SCS modding wiki page "Material" and the effect list
//! in SCS Blender Tools' shader presets (GPL; only the documented names are
//! used here, no code).

use anyhow::{Result, anyhow};

use crate::vfs::Vfs;

/// The material the game takes when a ground source is missing or empty (terrain-complete 10 [code]). No map data
/// names it, so the cook adds it by hand.
pub const NOTFOUND: &str = "/system/notfound/notfound.mat";

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Word(String),
    Str(String),
    Num(f32),
    Punct(char),
}

fn lex(text: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() {
        // Bytes, not chars: `0x85 as char` and `0xA0 as char` count as whitespace, and both turn
        // up inside UTF-8 letters (`Å`, `à`), which would split a word mid-letter.
        let c = b[i] as char;
        if b[i].is_ascii_whitespace() {
            i += 1;
        } else if c == '#' || (c == '/' && b.get(i + 1) == Some(&b'/')) {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if c == '/' && b.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i += 2;
        } else if c == '"' {
            let s = i + 1;
            i += 1;
            while i < b.len() && b[i] != b'"' {
                i += 1;
            }
            out.push(Tok::Str(String::from_utf8_lossy(&b[s..i.min(b.len())]).into_owned()));
            i += 1;
        } else if "{}:,()".contains(c) {
            out.push(Tok::Punct(c));
            i += 1;
        } else {
            let s = i;
            while i < b.len() && !b[i].is_ascii_whitespace() && !b"{}:,()\"".contains(&b[i]) {
                i += 1;
            }
            let w = &text[s..i];
            match w.parse::<f32>() {
                Ok(v) => out.push(Tok::Num(v)),
                Err(_) => out.push(Tok::Word(w.to_string())),
            }
        }
    }
    out
}

#[derive(Debug, Clone, Default)]
pub struct Material {
    pub path: String,
    pub effect: String,
    /// (slot name, `.tobj` path), in file order.
    pub textures: Vec<(String, String)>,
    /// Numeric attributes (`diffuse`, `shininess`, `aux[0]` ...).
    pub attributes: Vec<(String, Vec<f32>)>,
    /// The `substance` line (a `game_substance` name; `invis` for a piece wheels never hit), none when absent.
    pub substance: Option<String>,
}

impl Material {
    pub fn parse(text: &str, path: &str) -> Result<Self> {
        let t = lex(text);
        let mut m = Material { path: path.to_string(), ..Default::default() };
        let dir = path.rsplit_once('/').map_or("", |(d, _)| d).to_string();
        let resolve = |p: &str| if p.starts_with('/') { p.to_string() } else { format!("{dir}/{p}") };
        // Header: (effect|material) : "name" {
        let head = t.iter().position(|x| matches!(x, Tok::Str(_))).ok_or_else(|| anyhow!("{path}: no effect name"))?;
        if let Tok::Str(s) = &t[head] {
            m.effect = s.clone();
        }
        let mut i = head + 1;
        // Old layout keeps texture paths and names in separate keys.
        let mut flat_paths: Vec<(String, String)> = Vec::new();
        let mut flat_names: Vec<(String, String)> = Vec::new();
        while i < t.len() {
            let Tok::Word(key) = &t[i] else {
                i += 1;
                continue;
            };
            if t.get(i + 1) != Some(&Tok::Punct(':')) {
                i += 1;
                continue;
            }
            let key = key.clone();
            let base = key.split('[').next().unwrap_or("").to_string();
            let index = key.split_once('[').map(|(_, r)| r.trim_end_matches(']').to_string()).unwrap_or_else(|| "0".into());
            i += 2;
            match t.get(i) {
                Some(Tok::Str(s)) => {
                    let s = s.clone();
                    i += 1;
                    if base == "texture" && t.get(i) == Some(&Tok::Punct('{')) {
                        // texture : "slot" { source : "path" ... }
                        let mut depth = 0;
                        let mut source = None;
                        while i < t.len() {
                            match &t[i] {
                                Tok::Punct('{') => depth += 1,
                                Tok::Punct('}') => {
                                    depth -= 1;
                                    if depth == 0 {
                                        i += 1;
                                        break;
                                    }
                                }
                                Tok::Word(w) if w == "source" => {
                                    if let Some(Tok::Str(src)) = t.get(i + 2) {
                                        source = Some(resolve(src));
                                    }
                                }
                                _ => {}
                            }
                            i += 1;
                        }
                        if let Some(src) = source {
                            m.textures.push((s, src));
                        }
                    } else if base == "texture" {
                        flat_paths.push((index, resolve(&s)));
                    } else if base == "texture_name" {
                        flat_names.push((index, s));
                    } else if base == "substance" {
                        m.substance = Some(s);
                    }
                }
                Some(Tok::Num(v)) => {
                    let mut vals = vec![*v];
                    crate::material_clamps::convert_attribute(&key, &mut vals);
                    m.attributes.push((key, vals));
                    i += 1;
                }
                Some(Tok::Punct('{')) | Some(Tok::Punct('(')) => {
                    let mut vals = Vec::new();
                    i += 1;
                    while i < t.len() && !matches!(t[i], Tok::Punct('}') | Tok::Punct(')')) {
                        if let Tok::Num(v) = t[i] {
                            vals.push(v);
                        }
                        i += 1;
                    }
                    i += 1;
                    crate::material_clamps::convert_attribute(&key, &mut vals);
                    m.attributes.push((key, vals));
                }
                Some(Tok::Word(w)) if base == "substance" => {
                    m.substance = Some(w.clone());
                    i += 1;
                }
                _ => i += 1,
            }
        }
        for (idx, p) in flat_paths {
            let name = flat_names.iter().find(|(k, _)| *k == idx).map(|(_, n)| n.clone()).unwrap_or_else(|| format!("texture_{idx}"));
            m.textures.push((name, p));
        }
        Ok(m)
    }

    pub fn load(vfs: &Vfs, path: &str) -> Result<Self> {
        Self::parse(&String::from_utf8_lossy(&vfs.read(path)?), path)
    }

    pub fn texture(&self, slot: &str) -> Option<&str> {
        self.textures.iter().find(|(n, _)| n == slot).map(|(_, p)| p.as_str())
    }

    /// The colour texture: `texture_base`, else the first texture.
    pub fn base_texture(&self) -> Option<&str> {
        self.texture("texture_base").or_else(|| self.textures.first().map(|(_, p)| p.as_str()))
    }

    pub fn attribute(&self, key: &str) -> Option<&[f32]> {
        self.attributes.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_slice())
    }

    pub fn diffuse(&self) -> [f32; 3] {
        match self.attribute("diffuse") {
            Some(v) if v.len() >= 3 => [v[0], v[1], v[2]],
            _ => [1.0; 3],
        }
    }

    /// How the renderer treats this material. The rules come from looking at
    /// the stock content (Roadwright's renderer found them against the game).
    pub fn class(&self) -> MaterialClass {
        let e = self.effect.as_str();
        let parts: Vec<&str> = e.split('.').collect();
        if e.contains("water") {
            return MaterialClass::Water;
        }
        let hidden = e.contains("none.rfx")
            || e.starts_with("eut2.shadowmap")
            || e.contains("light.tex")
            || e.contains("window.night")
            || e.contains("lightmap.night")
            || e.contains("flare") || e.contains("awhite.decal.mult") // grime overlay: its multiply blend is not built, an alpha blend washes the board under it to white (docs/signs.md, Coastline Mining sign)
            || e.contains("sky")
            || (self.base_texture().is_none() && !e.contains("dif"));
        if hidden {
            return MaterialClass::Hidden;
        }
        // `weight.a.decal.over` (road edge strips): the soft edge needs the blend; a cut-out draws it at full strength (slice-defects rows 4, 10).
        if parts.contains(&"weight") && parts.contains(&"decal") && parts.contains(&"over") && !e.contains("dif.opac") {
            return MaterialClass::Blend;
        }
        let alpha_test = parts.iter().any(|p| matches!(*p, "a" | "test" | "alphatest" | "alpha_test"))
            || e.contains("grass")
            || e.contains("foliage")
            || e.contains(".veg")
            || e.contains("leaves");
        if alpha_test {
            return MaterialClass::AlphaTest;
        }
        let decal = e.contains("decal") || parts.contains(&"over");
        if decal || e.contains("glass") || parts.contains(&"blend") {
            return MaterialClass::Blend;
        }
        MaterialClass::Opaque
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MaterialClass {
    Opaque,
    AlphaTest,
    Blend,
    Water,
    Hidden,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_layouts() {
        let new = r#"effect : "eut2.dif.spec" {
            diffuse : { 1.0 , 0.5 , 0.25 }
            shininess : 40
            texture : "texture_base" {
                source : "grass.tobj"
                u_address : clamp
            }
        }"#;
        let m = Material::parse(new, "/m/a.mat").unwrap();
        assert_eq!(m.effect, "eut2.dif.spec");
        assert_eq!(m.base_texture(), Some("/m/grass.tobj"));
        assert_eq!(m.diffuse(), [1.0, 0.5, 0.25]);
        let old = r#"material : "eut2.dif.a.decal.over" {
            texture : "/t/x.tobj"
            texture_name : "texture_base"
            texture[1] : "y.tobj"
            texture_name[1] : "texture_over"
        }"#;
        let m = Material::parse(old, "/m/b.mat").unwrap();
        assert_eq!(m.texture("texture_over"), Some("/m/y.tobj"));
        assert_eq!(m.base_texture(), Some("/t/x.tobj"));
        assert_eq!(m.class(), MaterialClass::AlphaTest);
    }

    /// A word with a non-ASCII letter whose UTF-8 bytes include 0xA0 (`à` is C3 A0) or 0x85 (`Å` is C3 85)
    /// must not be cut inside the letter.
    #[test]
    fn non_ascii_word_does_not_panic() {
        let m = Material::parse("effect : \"eut2.dif\" {\n\tnote : voilà\n\tother : Åx\n\tshininess : 3\n}", "/m/c.mat").unwrap();
        assert_eq!(m.attribute("shininess"), Some(&[3.0][..]));
    }
}

#[cfg(test)]
mod clamp_tests {
    use super::*;

    /// material-constants.md sections 2 to 4 applied at parse time.
    #[test]
    fn s2_parse_applies_setter_clamps() {
        let m = Material::parse("effect : \"eut2.dif.spec\" {\n\tdiffuse : { 7 , -1 , 0.5 }\n\tshininess : 9000\n\treflection : 3\n\tqueue_bias : 263\n\tlod_switch_distance : 50\n}", "/m/d.mat").unwrap();
        assert_eq!(m.attribute("diffuse"), Some(&[5.0, 0.0, 0.5][..]));
        assert_eq!(m.attribute("shininess"), Some(&[8192.0][..]));
        assert_eq!(m.attribute("reflection"), Some(&[1.0][..]));
        assert_eq!(m.attribute("queue_bias"), Some(&[7.0][..]));
        assert_eq!(m.attribute("lod_switch_distance"), Some(&[2.0][..]));
    }

    #[test]
    fn s2_s3_parse_vector_and_glass_and_heightmap() {
        let m = Material::parse("effect : \"eut2.glass\" {\n\tspecular : ( 9 , 1 , -2 )\n\tglass_tint_opacity : 4\n\theightmap_height_range : { 100 , 300 }\n}", "/m/g.mat").unwrap();
        assert_eq!(m.attribute("specular"), Some(&[5.0, 1.0, 0.0][..]));
        assert_eq!(m.attribute("glass_tint_opacity"), Some(&[1.0][..]));
        assert_eq!(m.attribute("heightmap_height_range"), Some(&[1.0, 3.0][..]));
    }
}
