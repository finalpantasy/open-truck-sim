//! A stock menu screen: one layout script of the game (`/ui/<name>.sii`) turned into items that
//! draw with the game's own text and button templates and answer the mouse and the keyboard.
//!
//! The script gives places, layers, button values and look templates. What a button does and what a
//! screen shows beyond its script is bound by hand in the `menu_*.rs` files (`docs/ui.md`: the game's
//! code holds that part). Sources: the layout scripts and `/ui/template/*.sii` of the player's
//! install, read at run time; strings from `/locale/<lang>/*.sui` and `/locale/common.sui`.

use std::collections::HashMap;

use wts_formats::vfs::Vfs;
use wts_render::Renderer;
use wts_render::overlay::Overlay;

use super::{Assets, DESIGN_HEIGHT, DESIGN_WIDTH, Markup, Script};

/// The game's strings (`key[]` / `val[]`), English (United States).
pub struct Locale(HashMap<String, String>);

impl Locale {
    pub fn load(vfs: &Vfs) -> Locale {
        let mut map = HashMap::new();
        for path in ["/locale/common.sui", "/locale/en_us/localization.sui", "/locale/en_us/local.sii", "/locale/en_us/local.override.sii", "/locale/en_us/academy.sui", "/locale/en_us/tutorial_hints.sui", "/locale/en_us/local.steam.sii"] {
            let Ok(bytes) = vfs.read(path) else { continue };
            let text = String::from_utf8_lossy(&bytes);
            let quoted = |line: &str| {
                let v = line.split_once(':')?.1.trim().strip_prefix('"')?;
                let mut end = None;
                let mut esc = false;
                for (i, ch) in v.char_indices() {
                    if esc {
                        esc = false;
                    } else if ch == '\\' {
                        esc = true;
                    } else if ch == '"' {
                        end = Some(i);
                        break;
                    }
                }
                end.map(|e| v[..e].to_string())
            };
            let mut key: Option<String> = None;
            for line in text.lines() {
                let line = line.trim();
                if line.starts_with("key[]") {
                    key = quoted(line);
                } else if line.starts_with("val[]")
                    && let (Some(k), Some(v)) = (key.take(), quoted(line))
                {
                    map.insert(k, v.replace("\\n", "\n").replace("\\\"", "\""));
                }
            }
        }
        let mut locale = Locale(map);
        locale.resolve_nested();
        locale
    }

    /// A value that is only another key (`new` = `@@profile_create_t@@`) takes that key's text; a few passes cover chains.
    fn resolve_nested(&mut self) {
        for _ in 0..4 {
            let pending: Vec<(String, String)> = self.0.iter().filter(|(_, v)| v.contains("@@")).map(|(k, v)| (k.clone(), self.expand(v))).collect();
            let mut changed = false;
            for (k, v) in pending {
                if self.0.get(&k) != Some(&v) {
                    self.0.insert(k, v);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
    }

    #[cfg(test)]
    pub fn from_pairs(pairs: &[(&str, &str)]) -> Locale {
        let mut l = Locale(pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect());
        l.resolve_nested();
        l
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key).map(String::as_str)
    }

    /// `s` with every `@@key@@` the table knows replaced (colors are not in it and stay).
    pub fn expand(&self, s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        let mut rest = s;
        while let Some(at) = rest.find("@@") {
            out.push_str(&rest[..at]);
            let after = &rest[at + 2..];
            match after.find("@@") {
                Some(end) if self.0.contains_key(&after[..end]) => {
                    out.push_str(&self.0[&after[..end]]);
                    rest = &after[end + 2..];
                }
                Some(end) => {
                    out.push_str(&rest[at..at + end + 4]);
                    rest = &after[end + 2..];
                }
                None => {
                    out.push_str(&rest[at..]);
                    rest = "";
                }
            }
        }
        out.push_str(rest);
        out
    }
}

/// The game's button looks (`/ui/template/button.sii`): normal, selected, selected second, pressed, disabled.
#[derive(Clone, Default)]
pub struct ButtonLook {
    pub n: String,
    pub s: String,
    pub s2: String,
    pub p: String,
    pub d: String,
}

pub struct Templates {
    pub buttons: HashMap<String, ButtonLook>,
}

impl Templates {
    /// Button looks of `/ui/template/button*.sii`. Read as raw text: a look's markup may continue on the next
    /// line inside its quotes, which the unit parser cuts off at the line end.
    pub fn load(vfs: &Vfs) -> Templates {
        let mut buttons: HashMap<String, ButtonLook> = HashMap::new();
        for path in ["/ui/template/button.sii", "/ui/template/button.ats.sii"] {
            let Ok(bytes) = vfs.read(path) else { continue };
            let text = String::from_utf8_lossy(&bytes).into_owned();
            let mut lines = text.lines();
            let mut current: Option<String> = None;
            while let Some(line) = lines.next() {
                let t = line.trim();
                if let Some(rest) = t.strip_prefix("ui::button_template") {
                    current = rest.trim_start_matches([' ', ':']).split_whitespace().next().map(str::to_string);
                    if let Some(n) = &current {
                        buttons.entry(n.clone()).or_default();
                    }
                    continue;
                }
                let Some(name) = &current else { continue };
                let Some((key, value)) = t.split_once(':') else { continue };
                if !matches!(key.trim(), "n_pml" | "s_pml" | "s2_pml" | "p_pml" | "d_pml") {
                    continue;
                }
                let mut v = value.trim().strip_prefix('"').unwrap_or(value.trim()).to_string();
                while !v.ends_with('"') {
                    let Some(next) = lines.next() else { break };
                    v.push('\n');
                    v.push_str(next.trim_end());
                }
                v.truncate(v.trim_end_matches('"').len());
                let b = buttons.entry(name.clone()).or_default();
                match key.trim() {
                    "n_pml" => b.n = v,
                    "s_pml" => b.s = v,
                    "s2_pml" => b.s2 = v,
                    "p_pml" => b.p = v,
                    _ => b.d = v,
                }
            }
        }
        // The profile card's "incompatible profile" line is only for a profile the game cannot read; the look has no
        // condition for it, so it is cut here.
        if let Some(b) = buttons.get_mut("btn.widget.profile.launcher") {
            for l in [&mut b.n, &mut b.s, &mut b.s2, &mut b.p, &mut b.d] {
                if let Some(i) = l.find("<offset vshift=93>") {
                    l.truncate(i);
                }
            }
        }
        Templates { buttons }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Look {
    Normal,
    Selected,
    Pressed,
    Disabled,
}

enum Kind {
    /// `source`: the text template with its `%N` slots still in it, for `set_value`.
    Text { markup: Markup, args: Vec<String>, source: String },
    Button { looks: [Markup; 4], values: [String; 2] },
}

pub struct Item {
    pub id: i32,
    /// Names of the units this one sits under, nearest first.
    pub ancestors: Vec<String>,
    pub name: String,
    pub layer: i32,
    /// Left, right, top, bottom in design units, y up.
    pub coords: [f32; 4],
    pub visible: bool,
    pub enabled: bool,
    kind: Kind,
}

impl Item {
    pub fn is_button(&self) -> bool {
        matches!(self.kind, Kind::Button { .. })
    }
}

/// How the 1440 x 900 design space sits in the window: scaled to fit, centered.
#[derive(Clone, Copy, Debug)]
pub struct Fit {
    pub u: f32,
    pub ox: f32,
    pub oy: f32,
}

impl Fit {
    pub fn new(window: (f32, f32)) -> Fit {
        let u = (window.0 / DESIGN_WIDTH).min(window.1 / DESIGN_HEIGHT);
        Fit { u, ox: ((window.0 - DESIGN_WIDTH * u) * 0.5).round(), oy: ((window.1 - DESIGN_HEIGHT * u) * 0.5).round() }
    }

    /// A rectangle (left, right, top, bottom; y up) as window pixels (x, y, w, h).
    pub fn rect(&self, c: [f32; 4]) -> [f32; 4] {
        [self.ox + c[0] * self.u, self.oy + (DESIGN_HEIGHT - c[2]) * self.u, (c[1] - c[0]) * self.u, (c[2] - c[3]) * self.u]
    }

    /// A window point as design units, y up.
    pub fn design(&self, p: [f32; 2]) -> [f32; 2] {
        [(p[0] - self.ox) / self.u, DESIGN_HEIGHT - (p[1] - self.oy) / self.u]
    }
}

pub struct Screen {
    pub items: Vec<Item>,
}

impl Screen {
    /// Loads `path` (a `/ui/*.sii`). Units of kinds not listed in the module's doc are left out.
    pub fn load(vfs: &Vfs, path: &str, assets: &mut Assets, locale: &Locale, templates: &Templates, o: &mut Overlay, r: &mut Renderer) -> anyhow::Result<Screen> {
        let script = Script::load(vfs, path)?;
        let mut items = Vec::new();
        for e in &script.elements {
            let layer = e.unit.get("layer").and_then(|v| v.trim().parse().ok()).unwrap_or(0);
            let template = e.unit.get("look_template").unwrap_or("");
            let kind = match e.kind.as_str() {
                "ui::text" => match e.unit.get("text") {
                    Some(t) if !t.is_empty() => Kind::Text { markup: assets.compile(vfs, o, r, &locale.expand(t)), args: Vec::new(), source: String::new() },
                    _ => continue,
                },
                "ui::text_common" => {
                    let Some(t) = assets.template(template).map(str::to_string) else { continue };
                    let t = t.trim_start_matches(|c: char| c == '"' || c.is_whitespace()).to_string();
                    if e.unit.get("value").is_some_and(|v| v.contains("busy.mat")) {
                        continue; // the loading spinner of an online wait: nothing is loading here
                    }
                    let mut args: Vec<String> = e.unit.get("value").unwrap_or("").split('|').map(|a| locale.expand(a)).collect();
                    let mut t = locale.expand(&t);
                    wrap_args(vfs, assets, o, r, &mut t, &mut args, e.coords[1] - e.coords[0]);
                    Kind::Text { markup: assets.compile(vfs, o, r, &t), args, source: t }
                }
                "ui::button_common" => {
                    let own = |k: &str| e.unit.get(k).unwrap_or("").to_string();
                    let base = templates.buttons.get(template).cloned().unwrap_or_default();
                    let pick = |own: String, base: &str| if own.is_empty() { base.to_string() } else { own };
                    let (n, s, p, d) = (pick(own("n_pml"), &base.n), pick(own("s_pml"), &base.s), pick(own("p_pml"), &base.p), pick(own("d_pml"), &base.d));
                    // A value that is itself markup (an icon: `<img src=...>`) goes into the look in place of `%0`: arguments are plain text.
                    let value = locale.expand(&own("value"));
                    let inline = value.contains('<');
                    let mut c = |m: &str| if inline { assets.compile(vfs, o, r, &locale.expand(m).replace("%0", &value)) } else { assets.compile(vfs, o, r, &locale.expand(m)) };
                    if !inline && value.contains('|') {
                        // A card button: its value is the title, the description and the icon.
                        let args: Vec<String> = value.split('|').map(str::to_string).collect();
                        let width = e.coords[1] - e.coords[0];
                        let mut fill = |m: &str| { let t = fill_args(vfs, assets, o, r, &locale.expand(m), &args, width); assets.compile(vfs, o, r, &t) };
                        let looks = [fill(&n), fill(&s), fill(&p), fill(&d)];
                        Kind::Button { looks, values: [String::new(), String::new()] }
                    } else {
                    let looks = [c(&n), c(&s), c(&p), c(&d)];
                    Kind::Button { looks, values: [if inline { String::new() } else { value }, locale.expand(&own("value2"))] }
                    }
                }
                _ => continue,
            };
            let mut ancestors = Vec::new();
            let mut at = e.parent.clone();
            while !at.is_empty() && ancestors.len() < 32 {
                ancestors.push(at.clone());
                at = script.elements.iter().find(|p| p.name == at).map(|p| p.parent.clone()).unwrap_or_default();
            }
            items.push(Item { id: e.id, ancestors, name: e.name.clone(), layer, coords: e.coords, visible: true, enabled: true, kind });
        }
        items.sort_by_key(|i| i.layer);
        Ok(Screen { items })
    }

    /// Replaces the values of a card button (`|` values written into its look: the title, picture and so on).
    #[allow(clippy::too_many_arguments)]
    pub fn set_card(&mut self, vfs: &Vfs, assets: &mut Assets, locale: &Locale, templates: &Templates, o: &mut Overlay, r: &mut Renderer, id: i32, template: &str, value: &str) {
        self.set_card_pitch(vfs, assets, locale, templates, o, r, id, template, value, 0.0);
    }

    /// [`Screen::set_card`] with `pitch` units between the lines of wrapped text.
    #[allow(clippy::too_many_arguments)]
    pub fn set_card_pitch(&mut self, vfs: &Vfs, assets: &mut Assets, locale: &Locale, templates: &Templates, o: &mut Overlay, r: &mut Renderer, id: i32, template: &str, value: &str, pitch: f32) {
        let base = templates.buttons.get(template).cloned().unwrap_or_default();
        let Some(item) = self.items.iter_mut().find(|i| i.id == id && id != 0) else { return };
        let width = item.coords[1] - item.coords[0];
        let args: Vec<String> = locale.expand(value).split('|').map(str::to_string).collect();
        let mut fill = |m: &str| {
            let t = fill_args_pitch(vfs, assets, o, r, &locale.expand(m), &args, width, pitch);
            assets.compile(vfs, o, r, &t)
        };
        let looks = [fill(&base.n), fill(&base.s), fill(&base.p), fill(&base.d)];
        item.kind = Kind::Button { looks, values: [String::new(), String::new()] };
    }

    /// Sets the look of button `id` from `template` with markup `value` in place of `%0` (an inline picture in a label, as `add_button` does).
    #[allow(clippy::too_many_arguments)]
    pub fn set_inline(&mut self, vfs: &Vfs, assets: &mut Assets, locale: &Locale, templates: &Templates, o: &mut Overlay, r: &mut Renderer, id: i32, template: &str, value: &str) {
        let base = templates.buttons.get(template).cloned().unwrap_or_default();
        let value = locale.expand(value);
        let mut c = |m: &str| assets.compile(vfs, o, r, &locale.expand(m).replace("%0", &value));
        let looks = [c(&base.n), c(&base.s), c(&base.p), c(&base.d)];
        if let Some(i) = self.items.iter_mut().find(|i| i.id == id && id != 0) {
            i.kind = Kind::Button { looks, values: [String::new(), String::new()] };
        }
    }

    /// Adds a button the script does not have (a row the game's code makes), drawn with the look template `template`.
    #[allow(clippy::too_many_arguments)]
    pub fn add_button(&mut self, vfs: &Vfs, assets: &mut Assets, locale: &Locale, templates: &Templates, o: &mut Overlay, r: &mut Renderer, id: i32, template: &str, value: &str, coords: [f32; 4], layer: i32) {
        let base = templates.buttons.get(template).cloned().unwrap_or_default();
        // A value that is itself markup (an icon) goes into the look in place of `%0`.
        let value = locale.expand(value);
        let inline = value.contains('<');
        let mut c = |m: &str| if inline { assets.compile(vfs, o, r, &locale.expand(m).replace("%0", &value)) } else { assets.compile(vfs, o, r, &locale.expand(m)) };
        let looks = [c(&base.n), c(&base.s), c(&base.p), c(&base.d)];
        self.items.push(Item { id, ancestors: Vec::new(), name: String::new(), layer, coords, visible: true, enabled: true, kind: Kind::Button { looks, values: [if inline { String::new() } else { value }, String::new()] } });
        self.items.sort_by_key(|i| i.layer);
    }

    /// Adds a text the script does not have, drawn with the text template `template`; `args` are its `|` values.
    #[allow(clippy::too_many_arguments)]
    pub fn add_text(&mut self, vfs: &Vfs, assets: &mut Assets, locale: &Locale, o: &mut Overlay, r: &mut Renderer, id: i32, template: &str, args: &[&str], coords: [f32; 4], layer: i32) {
        let Some(t) = assets.template(template).map(str::to_string) else {
            eprintln!("ots ui: no text template {template}: item {id} is not drawn");
            return;
        };
        let t = t.trim_start_matches(|c: char| c == '"' || c.is_whitespace()).to_string();
        let t = locale.expand(&t);
        let markup = assets.compile(vfs, o, r, &t);
        let args = args.iter().map(|a| locale.expand(a)).collect();
        self.items.push(Item { id, ancestors: Vec::new(), name: String::new(), layer, coords, visible: true, enabled: true, kind: Kind::Text { markup, args, source: t } });
        self.items.sort_by_key(|i| i.layer);
    }

    /// Hides every item whose top edge is at or below `top` (design units, y up) except the ids in `keep`.
    pub fn hide_below(&mut self, top: f32, keep: &[i32]) {
        for i in self.items.iter_mut().filter(|i| i.coords[2] <= top && !keep.contains(&i.id)) {
            i.visible = false;
        }
    }

    /// Hides the items with these ids.
    pub fn hide_ids(&mut self, ids: &[i32]) {
        for i in self.items.iter_mut().filter(|i| i.id != 0 && ids.contains(&i.id)) {
            i.visible = false;
        }
    }

    pub fn item_mut(&mut self, id: i32) -> Option<&mut Item> {
        self.items.iter_mut().find(|i| i.id == id && id != 0)
    }

    /// Hides or shows the item with `id`.
    pub fn show(&mut self, id: i32, on: bool) {
        if let Some(i) = self.item_mut(id) {
            i.visible = on;
        }
    }

    /// Hides or shows every item under the unit named `name`.
    pub fn show_under(&mut self, name: &str, on: bool) {
        for i in self.items.iter_mut().filter(|i| i.ancestors.iter().any(|a| a == name)) {
            i.visible = on;
        }
    }

    /// Replaces the label (the first value) of a button, or the first argument of a text.
    pub fn set_label(&mut self, id: i32, text: &str) {
        if let Some(i) = self.item_mut(id) {
            match &mut i.kind {
                Kind::Button { values, .. } => values[0] = text.to_string(),
                Kind::Text { args, .. } => {
                    if args.is_empty() {
                        args.push(String::new());
                    }
                    args[0] = text.to_string();
                }
            }
        }
    }

    /// The topmost enabled, visible button under a design point.
    pub fn hit(&self, p: [f32; 2]) -> Option<i32> {
        self.items.iter().rev().find(|i| i.is_button() && i.visible && i.enabled && i.id != 0 && p[0] >= i.coords[0] && p[0] <= i.coords[1] && p[1] <= i.coords[2] && p[1] >= i.coords[3]).map(|i| i.id)
    }

    /// Ids of the visible, enabled buttons, top to bottom (the keyboard's order).
    pub fn focus_order(&self) -> Vec<i32> {
        let mut v: Vec<&Item> = self.items.iter().filter(|i| i.is_button() && i.visible && i.enabled && i.id != 0).collect();
        v.sort_by(|a, b| b.coords[2].total_cmp(&a.coords[2]).then(a.coords[0].total_cmp(&b.coords[0])));
        v.into_iter().map(|i| i.id).collect()
    }

    /// Draws every visible item. `selected` is the button under the mouse or the keyboard's focus; `pressed` the one held down.
    pub fn draw(&self, o: &mut Overlay, assets: &Assets, fit: Fit, selected: Option<i32>, pressed: Option<i32>) {
        for i in self.items.iter().filter(|i| i.visible) {
            let rect = fit.rect(i.coords);
            match &i.kind {
                Kind::Text { markup, args, .. } => {
                    let a: Vec<&str> = args.iter().map(String::as_str).collect();
                    assets.draw(o, markup, &a, rect, fit.u, 1.0);
                }
                Kind::Button { looks, values } => {
                    let look = if !i.enabled {
                        Look::Disabled
                    } else if pressed == Some(i.id) {
                        Look::Pressed
                    } else if selected == Some(i.id) {
                        Look::Selected
                    } else {
                        Look::Normal
                    };
                    let m = match look {
                        Look::Normal => &looks[0],
                        Look::Selected => &looks[1],
                        Look::Pressed => &looks[2],
                        Look::Disabled => &looks[3],
                    };
                    // A value with `|` in it is several arguments (title, description, icon of a card button).
                    let mut a: Vec<&str> = values[0].split('|').collect();
                    if a.len() == 1 {
                        a.push(values[1].as_str());
                    }
                    assets.draw(o, m, &a, rect, fit.u, 1.0);
                }
            }
        }
    }
}

/// Text templates whose markup continues on later lines inside its quotes: the unit parser cuts those at the line
/// end (only the first row of `txt.window.bcg_rect4` came through: a thin line). Reads `/ui/template/text*.sii`
/// raw and replaces such templates in `assets`. Single-line templates are left as they are.
pub fn fix_text_templates(vfs: &Vfs, assets: &mut Assets) {
    for path in ["/ui/template/text.sii", "/ui/template/text.ats.sii"] {
        let Ok(bytes) = vfs.read(path) else { continue };
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let mut lines = text.lines();
        let mut current: Option<String> = None;
        while let Some(line) = lines.next() {
            let t = line.trim();
            if let Some(rest) = t.strip_prefix("ui::text_template") {
                current = rest.trim_start_matches([' ', ':']).split_whitespace().next().map(str::to_string);
                continue;
            }
            let (Some(name), Some(value)) = (&current, t.strip_prefix("text:")) else { continue };
            let mut v = value.trim().strip_prefix('"').unwrap_or(value.trim()).to_string();
            if v.ends_with('"') {
                continue; // one line: already right
            }
            while !v.ends_with('"') {
                let Some(next) = lines.next() else { break };
                v.push('\n');
                v.push_str(next.trim_end());
            }
            v.truncate(v.trim_end_matches('"').len());
            assets.set_template(name, v);
        }
    }
}

impl Screen {
    /// Sets the values of a text item the way stock's `value:` does when they carry markup (`<color value=...>`):
    /// the values go into the template before it is compiled, so their tags are read as tags.
    #[allow(clippy::too_many_arguments)]
    pub fn set_value(&mut self, vfs: &Vfs, assets: &mut Assets, o: &mut Overlay, r: &mut Renderer, id: i32, values: &[&str]) {
        if let Some(Kind::Text { markup, args, source }) = self.item_mut(id).map(|i| &mut i.kind) {
            let mut t = source.clone();
            for (n, v) in values.iter().enumerate().rev() {
                t = t.replace(&format!("%{n}"), v);
            }
            *markup = assets.compile(vfs, o, r, &t);
            args.clear();
        }
    }

    /// Replaces all the values of a text item (`%0`, `%1`, ...).
    pub fn set_args(&mut self, id: i32, args: &[&str]) {
        if let Some(Kind::Text { args: a, .. }) = self.item_mut(id).map(|i| &mut i.kind) {
            *a = args.iter().map(|s| s.to_string()).collect();
        }
    }
}

/// A button look with its `|` values written into it: a value in a text slot breaks into lines of at most `width`
/// (measured in the font the slot is drawn in), any other (an icon path) goes in as it is.
fn fill_args(vfs: &Vfs, assets: &mut Assets, o: &mut Overlay, r: &mut Renderer, look: &str, args: &[String], width: f32) -> String {
    fill_args_pitch(vfs, assets, o, r, look, args, width, 0.0)
}

/// [`fill_args`] with `pitch` units from line to line in wrapped text (0: the engine's own break).
#[allow(clippy::too_many_arguments)]
fn fill_args_pitch(vfs: &Vfs, assets: &mut Assets, o: &mut Overlay, r: &mut Renderer, look: &str, args: &[String], width: f32, pitch: f32) -> String {
    let mut out = look.to_string();
    for (n, a) in args.iter().enumerate() {
        let slot = format!("%{n}");
        while let Some(at) = out.find(&slot) {
            let face = out[..at].rfind("font face=").and_then(|p| out[p + 10..].split(['>', ' ']).next()).map(str::to_string);
            // A margin before the slot narrows the line: `left`, then `right` (negative: from the right edge).
            let room = out[..at].rfind("<margin").map_or(width, |p| {
                let attr = |k: &str| out[p..].split('>').next().and_then(|t| t.split(k).nth(1)).and_then(|v| v.split([' ', '>']).next()).and_then(|v| v.trim_start_matches('=').parse::<f32>().ok()).unwrap_or(0.0);
                let (l, r) = (attr("left"), attr("right"));
                if r < 0.0 { width + r - l } else if r > 0.0 { r - l } else { width - l }
            });
            let in_img = out[..at].rfind('<').is_some_and(|p| out[p..].starts_with("<img"));
            let mut text = a.clone();
            if !in_img && let Some(font) = face.and_then(|f| assets.load_font(vfs, o, r, &f)) {
                let f = assets.font(font);
                let wide = |s: &str| f.width(f.scale, s) > room;
                let mut lines: Vec<String> = Vec::new();
                for word in a.split_whitespace() {
                    match lines.last_mut() {
                        Some(l) if !wide(&format!("{l} {word}")) => {
                            l.push(' ');
                            l.push_str(word);
                        }
                        _ => lines.push(word.to_string()),
                    }
                }
                text = lines.join(&if pitch > 0.0 { format!("<br pitch={pitch}>") } else { "<br>".to_string() });
            }
            out.replace_range(at..at + slot.len(), &text);
        }
    }
    out
}

/// Stock's texts break at the edge of their place; the markup engine does not. A text argument that is wider
/// than `width` (design units) goes into the template with `<br>` between its lines, measured in the template's font.
fn wrap_args(vfs: &Vfs, assets: &mut Assets, o: &mut Overlay, r: &mut Renderer, template: &mut String, args: &mut [String], width: f32) {
    let Some(face) = template.split("font face=").nth(1).and_then(|f| f.split(['>', ' ']).next()).map(str::to_string) else { return };
    let Some(font) = assets.load_font(vfs, o, r, &face) else { return };
    for (n, a) in args.iter_mut().enumerate() {
        let slot = format!("%{n}");
        if a.contains('<') || !template.contains(&slot) {
            continue;
        }
        let f = assets.font(font);
        let wide = |s: &str| f.width(f.scale, s) > width;
        if !wide(a) {
            continue;
        }
        let mut lines: Vec<String> = Vec::new();
        for word in a.split_whitespace() {
            match lines.last_mut() {
                Some(l) if !wide(&format!("{l} {word}")) => {
                    l.push(' ');
                    l.push_str(word);
                }
                _ => lines.push(word.to_string()),
            }
        }
        *template = template.replace(&slot, &lines.join("<br>"));
        a.clear();
    }
}

#[cfg(test)]
mod locale_tests {
    use super::*;

    /// `new` is `@@profile_create_t@@` in the game's table: the New Career button must read the title text, not the key.
    #[test]
    fn a_value_that_is_another_key_takes_its_text() {
        let l = Locale::from_pairs(&[("profile_create_t", "New Career"), ("new", "@@profile_create_t@@"), ("a", "@@b@@!"), ("b", "@@profile_create_t@@")]);
        assert_eq!(l.get("new"), Some("New Career"));
        assert_eq!(l.get("a"), Some("New Career!"));
        assert_eq!(l.expand("@@new@@"), "New Career");
    }

    #[test]
    fn unknown_keys_and_colors_stay_and_loops_end() {
        let l = Locale::from_pairs(&[("x", "@@y@@"), ("y", "@@x@@"), ("c", "@@clr_sel@@ ok"), ("lang_name", "English (United States)"), ("usa.mbd", "California")]);
        assert_eq!(l.get("c"), Some("@@clr_sel@@ ok"));
        assert!(l.get("x").is_some());
        assert_eq!(l.expand("@@lang_name@@ / @@usa.mbd@@"), "English (United States) / California");
    }
}
