//! A profile folder: `profile.sii`, `save/<slot>/{game,info}.sii`. The folder name is the
//! profile name hex-encoded (as the game names them).
//!
//! Writes: `game.sii` as plain BSII and `info.sii` as text. The game loads both (checked in
//! stock ATS 1.62 through rw-runner, 2026-12-07). `ScsC` is not written: the game checks its
//! HMAC and the key is not public.

use std::path::{Path, PathBuf};

use crate::{bsii::Document, container, game::GameSave, text::TextDoc};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}: {1}")]
    Io(PathBuf, std::io::Error),
    #[error("{0}: {1}")]
    Container(PathBuf, container::Error),
    #[error("{0}: {1}")]
    Bsii(PathBuf, crate::bsii::Error),
    #[error("{0}: {1}")]
    Text(PathBuf, String),
    #[error("{0}: not a SII save (neither BSII nor SiiNunit text)")]
    NotBinary(PathBuf),
    #[error("{0}: {1}")]
    Game(PathBuf, crate::game::Error),
    #[error("{0}: no `{1}` in the file")]
    Missing(PathBuf, &'static str),
    #[error("{0}: cached_stats has {1} entries, a profile holds 0 or 20; refusing to replace it")]
    CachedStatsLength(PathBuf, usize),
    #[error("a profile named {0:?} already exists")]
    Exists(String),
}

fn read(p: &Path) -> Result<container::Decoded, Error> {
    let b = std::fs::read(p).map_err(|e| Error::Io(p.into(), e))?;
    container::decode(&b).map_err(|e| Error::Container(p.into(), e))
}

/// Unescapes a quoted text string (`"..."`, `\"`, `\`, `\xNN`).
pub fn unquote(s: &str) -> String {
    let s = s.trim();
    let s = s.strip_prefix('"').and_then(|x| x.strip_suffix('"')).unwrap_or(s);
    let mut out = Vec::with_capacity(s.len());
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 1 < b.len() {
            if b[i + 1] == b'x' && i + 3 < b.len() {
                // Bytes, not a str slice: the window may end inside a multi-byte character.
                let hex = |c: u8| (c as char).to_digit(16);
                if let (Some(h), Some(l)) = (hex(b[i + 2]), hex(b[i + 3])) {
                    out.push((h * 16 + l) as u8);
                    i += 4;
                    continue;
                }
            }
            out.push(b[i + 1]);
            i += 2;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Profile data for the menu's profile picker.
#[derive(Debug, Clone, PartialEq)]
pub struct Profile {
    pub dir: PathBuf,
    pub name: String,
    pub company_name: String,
    /// Company Branding logo: a file stem of `/material/ui/player_logo/` (`logo_0`), empty before Branding.
    pub logo: String,
    /// `usa` or `europe`, from `map_path`.
    pub map: String,
    pub brand: String,
    /// Face picture number (`/material/ui/driver/<face>`).
    pub face: String,
    /// `male` (the gender button of New Career).
    pub male: bool,
    pub experience: u64,
    pub distance_km: u64,
    /// `save_time` and `creation_time` of `profile.sii` (Unix seconds); -1 when the file has none (firstjob A 2.2, 2.4).
    pub save_time: i64,
    pub creation_time: i64,
    pub version: u32,
    /// World of Trucks link name; empty when not connected.
    pub online_user_name: String,
    /// `user_data[4]`, the roads-explored fraction as text; empty while the profile has not played.
    pub user_data4: String,
    /// Number of `active_mods` entries.
    pub active_mods: u32,
    /// `cached_stats[20]`: a game save's `economy.relations` must equal it (save-format.md 13.1 load rule).
    pub cached_stats: [u8; 20],
}

/// What the New Career screens collect (`profile_create.sii`: driver page and settings page).
#[derive(Debug, Clone, PartialEq)]
pub struct NewProfile {
    pub name: String,
    /// File name of the chosen face picture (`/material/ui/driver/<face>.mat`).
    pub face: u32,
    pub male: bool,
    /// `/map/usa.mbd`: the map module chosen on the settings page.
    pub map_path: String,
}

/// One save slot for the load screen.
#[derive(Debug, Clone, PartialEq)]
pub struct SaveSlot {
    /// Folder name under `save/`: `1`, `autosave`, `autosave_job_3`...
    pub slot: String,
    pub name: String,
    /// In-game minutes.
    pub game_time: u64,
    /// Unix seconds when written.
    pub file_time: u64,
}

impl Profile {
    /// The `cached_stats` a first save must copy into `economy.relations` (save-format-complete 14, measured 12-12:
    /// stock refuses a save whose `relations` differ from the profile's `cached_stats` in any byte or in length). A profile
    /// that has none (made by hand, `cached_stats: 0` or no key) gets 20 random bytes now, as stock does at profile creation;
    /// the old file is kept as `profile.sii.bak` first. An array of any other length is an error (it is not ours to replace).
    pub fn ensure_cached_stats(&self) -> Result<[u8; 20], Error> {
        let path = self.dir.join("profile.sii");
        let d = read(&path)?;
        let text = String::from_utf8_lossy(&d.bytes).into_owned();
        let t = TextDoc::parse(&text);
        let u = t.units.iter().position(|u| u.kind == "user_profile").ok_or(Error::Missing(path.clone(), "user_profile"))?;
        let have = t.units[u].array("cached_stats");
        if !have.is_empty() && have.len() != 20 {
            return Err(Error::CachedStatsLength(path, have.len()));
        }
        if have.len() == 20 {
            let mut b = [0u8; 20];
            for (i, v) in have.iter().enumerate() {
                b[i] = v.trim().parse().unwrap_or(0);
            }
            return Ok(b);
        }
        let b = random_cached_stats(fallback_seed());
        let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
        let mut out = String::new();
        let mut inside = false;
        for (i, l) in t.lines.iter().enumerate() {
            let tr = l.trim();
            if i == t.units[u].line {
                inside = true;
            } else if inside && tr == "}" {
                out.push_str(&format!(" cached_stats: 20{eol}"));
                for (i, v) in b.iter().enumerate() {
                    out.push_str(&format!(" cached_stats[{i}]: {v}{eol}"));
                }
                inside = false;
            } else if inside && tr.split_once(':').is_some_and(|(k, _)| k.trim().split('[').next() == Some("cached_stats")) {
                continue;
            }
            out.push_str(l);
        }
        let bak = self.dir.join("profile.sii.bak");
        std::fs::copy(&path, &bak).map_err(|e| Error::Io(bak, e))?;
        write_atomic(&path, out.as_bytes())?;
        Ok(b)
    }

    pub fn open(dir: &Path) -> Result<Self, Error> {
        let p = dir.join("profile.sii");
        let d = read(&p)?;
        let t = TextDoc::parse(&String::from_utf8_lossy(&d.bytes));
        let u = t.unit("user_profile").ok_or(Error::Missing(p.clone(), "user_profile"))?;
        let get = |k| u.get(k).unwrap_or("");
        let map_path = unquote(get("map_path"));
        Ok(Profile {
            dir: dir.into(),
            name: unquote(get("profile_name")),
            company_name: unquote(get("company_name")),
            logo: unquote(get("logo")),
            map: if map_path.contains("usa") { "usa".into() } else { "europe".into() },
            face: unquote(get("face")),
            male: get("male") == "true",
            brand: unquote(get("brand")),
            experience: get("cached_experience").parse().unwrap_or(0),
            distance_km: get("cached_distance").parse().unwrap_or(0),
            save_time: get("save_time").parse().unwrap_or(-1),
            creation_time: get("creation_time").parse().unwrap_or(-1),
            version: get("version").parse().unwrap_or(0),
            online_user_name: unquote(get("online_user_name")),
            user_data4: unquote(get("user_data[4]")),
            active_mods: u.array("active_mods").len() as u32,
            cached_stats: {
                let mut b = [0u8; 20];
                for (i, v) in u.array("cached_stats").iter().take(20).enumerate() {
                    b[i] = v.trim().parse().unwrap_or(0);
                }
                b
            },
        })
    }

    /// Creates the profile folder with the `profile.sii` stock writes on Confirm (new-game spec 2.5): no
    /// brand, company or logo yet, empty `user_data`, `active_mods` 0, `version` 6. The folder name is the
    /// hex of the name; a name that is already taken (compared byte for byte) is refused. Written as text,
    /// which the game reads (`ScsC` needs a key that is not public).
    pub fn create(profiles: &Path, new: &NewProfile, now_unix: u64) -> Result<Profile, Error> {
        let dir = profiles.join(folder_name(&new.name));
        if dir.exists() {
            return Err(Error::Exists(new.name.clone()));
        }
        std::fs::create_dir_all(dir.join("save")).map_err(|e| Error::Io(dir.clone(), e))?;
        write_atomic(&dir.join("profile.sii"), new_profile_text(new, now_unix).as_bytes())?;
        write_atomic(&dir.join("config.cfg"), NEW_PROFILE_CONFIG.as_bytes())?;
        // A new profile has not been through the Input Wizard (spec new-game.md 10.17).
        write_atomic(&dir.join("config_local.cfg"), crate::option_files::new_profile_local_cfg().as_bytes())?;
        Profile::open(&dir)
    }

    /// `user_data[slot]` of `profile.sii` as the file prints it (unquoted); `None` when the slot is absent or empty
    /// (firstjob-complete A 2.4b: "value missing" shows `N / A`).
    pub fn user_data(&self, slot: usize) -> Option<String> {
        let d = read(&self.dir.join("profile.sii")).ok()?;
        let t = TextDoc::parse(&String::from_utf8_lossy(&d.bytes));
        let v = unquote(t.unit("user_profile")?.get(&format!("user_data[{slot}]"))?);
        (!v.is_empty()).then_some(v)
    }

    /// Truck Preference confirmed: stores the brand (a `/def/vehicle/truck_desktop/` file name without `.sii`).
    pub fn set_brand(&self, brand: &str) -> Result<(), Error> {
        self.edit_profile(&[("brand", crate::text::quote_str(brand))])
    }

    /// Company Branding confirmed (`first-job.md` 9.7): stores the company name and the logo as a bare token,
    /// the way stock writes it (`logo: logo_0`, measured); an empty logo stays `""`.
    /// firstjob-complete E 5 `[measured]` (Branding Confirm, R8): this is a profile save, so `save_time` moves to now (1796743913 ->
    /// 1796744470) and `profile.bak.sii` is not touched (C 5.3: only the career load finish writes it); no game save is written.
    pub fn set_company(&self, name: &str, logo: &str) -> Result<(), Error> {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        self.set_company_at(name, logo, now)
    }

    /// [`Profile::set_company`] with the clock given.
    pub fn set_company_at(&self, name: &str, logo: &str, now_unix: u64) -> Result<(), Error> {
        let token = if logo.is_empty() { crate::text::quote_str(logo) } else { logo.to_string() };
        self.edit_profile(&[("company_name", crate::text::quote_str(name)), ("logo", token), ("save_time", now_unix.to_string())])?;
        // firstjob-complete E 2.12 R39 (E50): a profile save also stamps `creation_time` when it is -1.
        let path = self.dir.join("profile.sii");
        let mut t = TextDoc::parse(&String::from_utf8_lossy(&read(&path)?.bytes));
        if let Some(u) = t.units.iter().position(|u| u.kind == "user_profile") {
            if t.units[u].get("creation_time").is_some_and(|v| v.trim() == "-1") {
                t.set(u, "creation_time", &now_unix.to_string());
                write_atomic(&path, t.to_string().as_bytes())?;
            }
        }
        Ok(())
    }

    /// Replaces the values of existing `user_profile` fields and writes the file back as text.
    fn edit_profile(&self, fields: &[(&str, String)]) -> Result<(), Error> {
        let path = self.dir.join("profile.sii");
        let d = read(&path)?;
        let mut t = TextDoc::parse(&String::from_utf8_lossy(&d.bytes));
        let u = t.units.iter().position(|u| u.kind == "user_profile").ok_or(Error::Missing(path.clone(), "user_profile"))?;
        for (k, v) in fields {
            if !t.set(u, k, v) {
                return Err(Error::Missing(path, "profile field"));
            }
        }
        write_atomic(&path, t.to_string().as_bytes())
    }

    /// The fields a game save refreshes in `profile.sii` before writing it (spec `save-format.md` 9.2 and 9.3):
    /// experience, distance, `customization` (the largest game time any save had), `cached_stats`, and
    /// `user_data` slots 5 to 12 and 16. `save_time` is the info's `file_time`. Slots 4, 20 and the rest keep
    /// their values; no field is added.
    /// firstjob-complete E 2.12 `[code]` (R39, row E-50): saving the profile sets `save_time` to now, and `creation_time` too when it is -1.
    /// save-format-complete 2, S12: profile.sii mirrors; keys a stock profile lacks are not added (P1: other slots copied unchanged).
    fn refresh_profile(&self, m: &crate::game::ProfileMirror, now_unix: u64) -> Result<(), Error> {
        let path = self.dir.join("profile.sii");
        let d = read(&path)?;
        let mut t = TextDoc::parse(&String::from_utf8_lossy(&d.bytes));
        let u = t.units.iter().position(|u| u.kind == "user_profile").ok_or(Error::Missing(path.clone(), "user_profile"))?;
        let old: u64 = t.units[u].get("customization").and_then(|v| v.trim().parse().ok()).unwrap_or(0);
        let mut set = |k: String, v: String| {
            // A profile from stock always has these; a hand-made one without them is left as it is.
            t.set(u, &k, &v);
        };
        set("cached_experience".into(), m.experience.to_string());
        set("cached_distance".into(), m.distance.to_string());
        set("customization".into(), old.max(u64::from(m.game_time)).to_string());
        for (i, v) in m.relations.iter().enumerate() {
            set(format!("cached_stats[{i}]"), v.to_string());
        }
        for (slot, v) in [
            (5, m.deliveries.to_string()),
            (6, m.trucks.to_string()),
            (7, m.garages_small.to_string()),
            (8, m.garages_large.to_string()),
            (9, m.game_minutes.to_string()),
            (10, m.real_minutes.to_string()),
            (16, m.trailers.to_string()),
        ] {
            set(format!("user_data[{slot}]"), v);
        }
        for (slot, v) in [(11, &m.truck_model), (12, &m.models_owned)] {
            set(format!("user_data[{slot}]"), crate::text::quote_str(v));
        }
        set("save_time".into(), now_unix.to_string());
        // firstjob-complete E R39: a profile save also stamps `creation_time` when it is -1 (a field the file lacks is not added).
        if t.units[u].get("creation_time").is_some_and(|v| v.trim() == "-1") {
            t.set(u, "creation_time", &now_unix.to_string());
        }
        write_atomic(&path, t.to_string().as_bytes())
    }

    /// Whether the Input Wizard has run for this profile: `g_input_configured` of `config_local.cfg` is "1".
    pub fn input_configured(&self) -> bool {
        std::fs::read_to_string(self.dir.join("config_local.cfg")).is_ok_and(|t| t.lines().any(|l| l.contains("g_input_configured") && l.contains("\"1\"")))
    }

    /// Records that the Input Wizard ran (or was skipped).
    pub fn set_input_configured(&self) -> Result<(), Error> {
        self.set_local_cvars(&[("g_input_configured", "1")])
    }

    /// R31 Apply: `g_hshifter_layout`, `g_trans` (0 simple, 1 sequential, 2 H-shifter, 3 automatic) and
    /// `g_input_configured 1`, written to this profile's `config_local.cfg`.
    pub fn apply_input(&self, gearbox: u32, layout: &str) -> Result<(), Error> {
        self.set_local_cvars(&[("g_hshifter_layout", layout), ("g_trans", &gearbox.min(3).to_string()), ("g_input_configured", "1")])
    }

    /// Sets `uset` cvars in `config_local.cfg`: an existing line of the same name is dropped, the new one appended.
    pub fn set_local_cvars(&self, vars: &[(&str, &str)]) -> Result<(), Error> {
        let path = self.dir.join("config_local.cfg");
        let old = std::fs::read_to_string(&path).unwrap_or_default();
        let mut text = String::new();
        for l in old.lines() {
            let mut w = l.split_whitespace();
            let hit = w.next() == Some("uset") && w.next().is_some_and(|n| vars.iter().any(|(k, _)| *k == n));
            if !hit {
                text.push_str(l);
                text.push('\n');
            }
        }
        for (k, v) in vars {
            text.push_str(&format!("uset {k} \"{v}\"\n"));
        }
        write_atomic(&path, text.as_bytes())
    }

    /// The value of cvar `name` in this profile's `config_local.cfg`.
    pub fn local_cvar(&self, name: &str) -> Option<String> {
        let text = std::fs::read_to_string(self.dir.join("config_local.cfg")).ok()?;
        text.lines().rev().find_map(|l| {
            let mut w = l.split_whitespace();
            (w.next()? == "uset" && w.next()? == name).then(|| w.next().map(|v| v.trim_matches('"').to_string()))?
        })
    }

    /// The value of cvar `name` in this profile's `config.cfg` (`uset <name> "<value>"`; the last line wins).
    pub fn cvar(&self, name: &str) -> Option<String> {
        let text = std::fs::read_to_string(self.dir.join("config.cfg")).ok()?;
        text.lines().rev().find_map(|l| {
            let mut w = l.split_whitespace();
            (w.next()? == "uset" && w.next()? == name).then(|| w.next().map(|v| v.trim_matches('"').to_string()))?
        })
    }

    /// Sets cvar `name` in `config.cfg`: the line is replaced in place, or appended.
    pub fn set_cvar(&self, name: &str, value: &str) -> Result<(), Error> {
        let path = self.dir.join("config.cfg");
        let old = std::fs::read_to_string(&path).unwrap_or_default();
        let line = format!("uset {name} \"{value}\"");
        let mut found = false;
        let mut text = String::new();
        for l in old.lines() {
            let mut w = l.split_whitespace();
            if w.next() == Some("uset") && w.next() == Some(name) {
                if !found {
                    text.push_str(&line);
                    text.push('\n');
                }
                found = true;
            } else {
                text.push_str(l);
                text.push('\n');
            }
        }
        if !found {
            text.push_str(&line);
            text.push('\n');
        }
        write_atomic(&path, text.as_bytes())
    }

    /// Every profile folder under `<home>/profiles`.

    pub fn list(profiles: &Path) -> Vec<Profile> {
        let Ok(rd) = std::fs::read_dir(profiles) else { return vec![] };
        let mut v: Vec<Profile> = rd.flatten().filter_map(|e| Profile::open(&e.path()).ok()).collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        v
    }

    /// Save slots, newest first.
    /// save-format-complete L1, S9: slots are folders under save/ with an info.sii; a folder without one is not listed.
    pub fn saves(&self) -> Vec<SaveSlot> {
        let Ok(rd) = std::fs::read_dir(self.dir.join("save")) else { return vec![] };
        let mut v: Vec<SaveSlot> = rd
            .flatten()
            .filter_map(|e| {
                let slot = e.file_name().to_string_lossy().into_owned();
                let d = read(&e.path().join("info.sii")).ok()?;
                let t = TextDoc::parse(&String::from_utf8_lossy(&d.bytes));
                let u = t.unit("save_container")?;
                Some(SaveSlot {
                    slot,
                    name: unquote(u.get("name").unwrap_or("")),
                    game_time: u.get("time").and_then(|x| x.parse().ok()).unwrap_or(0),
                    file_time: u.get("file_time").and_then(|x| x.parse().ok()).unwrap_or(0),
                })
            })
            .collect();
        v.sort_by(|a, b| b.file_time.cmp(&a.file_time));
        v
    }

    /// `active_mods` of `profile.sii`, in file order: (package id, display name). Each entry is
    /// written `"id|Display name"` (SCS modding wiki, "Mod manager").
    pub fn active_mods(&self) -> Result<Vec<(String, String)>, Error> {
        let p = self.dir.join("profile.sii");
        let d = read(&p)?;
        let t = TextDoc::parse(&String::from_utf8_lossy(&d.bytes));
        let u = t.unit("user_profile").ok_or(Error::Missing(p, "user_profile"))?;
        Ok(u.array("active_mods")
            .into_iter()
            .map(|v| {
                let v = unquote(v);
                match v.split_once('|') {
                    Some((id, name)) => (id.to_string(), name.to_string()),
                    None => (v.clone(), v),
                }
            })
            .collect())
    }

    /// Rewrites `active_mods` (file order as given), leaving every other line as it was. The file
    /// is written as text, which the game reads.
    pub fn set_active_mods(&self, mods: &[(String, String)]) -> Result<(), Error> {
        let p = self.dir.join("profile.sii");
        let d = read(&p)?;
        let text = with_active_mods(&String::from_utf8_lossy(&d.bytes), mods).ok_or(Error::Missing(p.clone(), "user_profile"))?;
        write_atomic(&p, text.as_bytes())
    }

    pub fn load_game(&self, slot: &str) -> Result<GameSave, Error> {
        load_game_file(&self.dir.join("save").join(slot).join("game.sii"))
    }

    /// Writes `game` into `slot` (BSII, or text when it was read from text) with an `info.sii` named
    /// `name`. The info starts from `template`'s (the source save: its dependencies and explored ratio,
    /// save-delivery.md 10.5), else the slot's own; the mirror fields come from `game`.
    /// firstjob-complete C 5.2 `[measured]`: `info.sii` first, then `game.sii`, then `profile.sii`, each through `.atomic` and a rename.
    /// save-format-complete 6, S9, S11: file list of one save (game.sii, profile.sii, info.sii); info mirrors set from the game.
    pub fn write_game(&self, slot: &str, template: &str, game: &GameSave, name: &str, now_unix: u64) -> Result<(), Error> {
        let dir = self.dir.join("save").join(slot);
        std::fs::create_dir_all(&dir).map_err(|e| Error::Io(dir.clone(), e))?;
        let src = [self.dir.join("save").join(template).join("info.sii"), dir.join("info.sii")]
            .into_iter()
            .find(|p| p.is_file())
            .ok_or(Error::Missing(dir.join("info.sii"), "info.sii template"))?;
        let d = read(&src)?;
        let mut info = TextDoc::parse(&String::from_utf8_lossy(&d.bytes));
        let ui = info.units.iter().position(|u| u.kind == "save_container").ok_or(Error::Missing(src.clone(), "save_container"))?;
        // The clock alone: a summary fails on any missing unit or field and would write 0.
        let game_time = game.game_time().map_err(|e| Error::Game(dir.join("game.sii"), e))?;
        let sum = game.summary().ok();
        info.set(ui, "name", &crate::text::quote_str(name));
        info.set(ui, "time", &game_time.to_string());
        info.set(ui, "file_time", &now_unix.to_string());
        // The load list shows the bank and xp from info.sii (menus-and-autosave.md 4.13).
        if let Some(s) = &sum {
            info.set(ui, "info_money_account", &s.money.to_string());
            info.set(ui, "info_players_experience", &s.xp.to_string());
        }
        if let Ok(counts) = game.info_counts() {
            for (f, v) in ["info_visited_cities", "info_unlocked_dealers", "info_unlocked_recruitments"].into_iter().zip(counts) {
                if let Some(v) = v {
                    info.set(ui, f, &v.to_string());
                }
            }
        }
        let bytes = if game.is_text() { crate::text::to_text(&game.doc).into_bytes() } else { game.doc.to_bytes() };
        // firstjob-complete C 5.2 `[measured]`: `info.sii` is written first, then `game.sii`, then `profile.sii`.
        write_atomic(&dir.join("info.sii"), info.to_string().as_bytes())?;
        write_atomic(&dir.join("game.sii"), &bytes)?;
        // A save without the units the mirror reads (a hand-made one) leaves the profile as it was.
        if let Ok(m) = game.profile_mirror() {
            self.refresh_profile(&m, now_unix)?;
        }
        Ok(())
    }

    /// The slot the next write of a rotating autosave set goes to (`autosave_drive`,
    /// `autosave_job`): ten folders, `base` and `base_1` to `base_9`; the first with no save,
    /// else the one with the oldest `file_time` (menus-and-autosave.md 4.12).
    pub fn next_rotating_slot(&self, base: &str) -> String {
        let names = (0..ROTATING_SLOTS).map(|i| if i == 0 { base.to_string() } else { format!("{base}_{i}") });
        let mut oldest: Option<(u64, String)> = None;
        for name in names {
            let info = self.dir.join("save").join(&name).join("info.sii");
            let Some(t) = read(&info).ok().map(|d| TextDoc::parse(&String::from_utf8_lossy(&d.bytes))) else { return name };
            let ft = t.unit("save_container").and_then(|u| u.get("file_time")).and_then(|x| x.parse().ok()).unwrap_or(0);
            if oldest.as_ref().is_none_or(|o| ft < o.0) {
                oldest = Some((ft, name));
            }
        }
        oldest.map_or_else(|| base.to_string(), |o| o.1)
    }
}

/// Slots in each rotating autosave set (menus-and-autosave.md 4.12).
pub const ROTATING_SLOTS: usize = 10;

/// `profile.sii` text with its `active_mods` array replaced. `None` without a `user_profile` unit.
fn with_active_mods(text: &str, mods: &[(String, String)]) -> Option<String> {
    let ours = |line: &str| {
        let key = line.split_once(':').map_or("", |(k, _)| k.trim());
        key == "active_mods" || key.strip_prefix("active_mods[").is_some_and(|k| k.ends_with(']'))
    };
    let mut array = format!(" active_mods: {}\n", mods.len());
    for (i, (id, name)) in mods.iter().enumerate() {
        array.push_str(&format!(" active_mods[{i}]: {}\n", crate::text::quote_str(&format!("{id}|{name}"))));
    }
    let mut out = String::with_capacity(text.len() + array.len());
    let (mut inside, mut found, mut written) = (false, false, false);
    for line in text.split_inclusive('\n') {
        let t = line.trim();
        if !inside {
            inside = t.starts_with("user_profile") && t.ends_with('{');
            found |= inside;
        } else if ours(t) {
            if !written {
                out.push_str(&array);
                written = true;
            }
            continue;
        } else if t == "}" {
            if !written {
                out.push_str(&array);
                written = true;
            }
            inside = false;
        }
        out.push_str(line);
    }
    found.then_some(out)
}

/// `cached_discovery`: entry 20*i..20*i+19 is SHA-1 of the single byte i, i = 0..39 (spec save-format.md 13.1).
pub(crate) fn cached_discovery() -> Vec<u8> {
    use sha1::{Digest, Sha1};
    (0u8..40).flat_map(|i| Sha1::digest([i]).to_vec()).collect()
}

/// `cached_stats`: 20 bytes from the OS random source; if it fails, the SHA-1 of an 8-byte value (spec 13.1).
/// A seed for [`fallback_cached_stats`] that differs between calls, processes and runs: the clock's nanoseconds mixed with a counter and the process id.
fn fallback_seed() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64);
    let n = N.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
    (t ^ n.wrapping_mul(0x9E37_79B9_7F4A_7C15)).rotate_left(17) ^ (u64::from(std::process::id()) << 32)
}

pub(crate) fn random_cached_stats(seed: u64) -> [u8; 20] {
    let mut b = [0u8; 20];
    if getrandom::fill(&mut b).is_err() {
        b = fallback_cached_stats(seed);
    }
    b
}

/// The fallback when the OS random source fails: the SHA-1 of an 8-byte value (spec 13.1).
pub(crate) fn fallback_cached_stats(seed: u64) -> [u8; 20] {
    use sha1::{Digest, Sha1};
    Sha1::digest(seed.to_le_bytes()).into()
}

/// The text of a fresh `profile.sii`, in the order the game writes its fields.
fn new_profile_text(n: &NewProfile, now_unix: u64) -> String {
    let mut t = String::from("SiiNunit
{
");
    // The unit name is a random 64-bit id in stock; the time and face make ours unique per profile.
    let id = (now_unix << 16 ^ u64::from(n.face) << 1 ^ u64::from(n.male)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    t.push_str(&format!("user_profile : {} {{
", crate::bsii::nameless_text(id)));
    t.push_str(&format!(" face: {}
 brand: \"\"
 map_path: {}
 logo: \"\"
 company_name: \"\"
 male: {}
 cached_experience: 0
 cached_distance: 0
", n.face, crate::text::quote_str(&n.map_path), n.male));
    t.push_str(" user_data: 22
");
    for i in 0..22 {
        t.push_str(&format!(" user_data[{i}]: {}
", if i == 20 { "0" } else { "\"\"" }));
    }
    t.push_str(" active_mods: 0
 customization: 0
 cached_stats: 20
");
    for (i, b) in random_cached_stats(id).iter().enumerate() {
        t.push_str(&format!(" cached_stats[{i}]: {b}
"));
    }
    t.push_str(" cached_discovery: 800
");
    for (i, b) in cached_discovery().iter().enumerate() {
        t.push_str(&format!(" cached_discovery[{i}]: {b}
"));
    }
    t.push_str(&format!(" version: 6
 online_user_name: \"\"
 online_password: \"\"
 profile_name: {}
 creation_time: {now_unix}
 save_time: {now_unix}
}}

}}
", crate::text::quote_str(&n.name)));
    t
}

/// Writes `<target>.atomic`, then renames it over the target (spec `save-format.md` 9.1).
fn write_atomic(p: &Path, bytes: &[u8]) -> Result<(), Error> {
    crate::atomic::write_atomic(p, bytes, crate::atomic::Backup::Off).map_err(|e| Error::Io(p.into(), e))
}

/// The `config.cfg` of a new profile: the values `new-game.md` 2.5 and 3 measured for a fresh one. The game
/// fills every other variable with its default.
const NEW_PROFILE_CONFIG: &str = "# prism3d variable config data

uset g_show_tutorial_hints \"1\"
uset g_desktop_tutorial \"1\"
uset g_input_configured \"0\"
uset g_park_brake_init \"0\"
";

/// A 2.7: the builds listed in `<home>/backups.txt`: serialized strings (an 8-byte little-endian length, then the bytes;
/// `[measured]` one entry = 17 bytes for `1.62.2.2s`). Read only when the file exists and is at most 1,048,576 bytes;
/// otherwise nothing is listed (so the backup runs).
pub fn backups_listed(home: &Path) -> Vec<String> {
    let p = home.join("backups.txt");
    let Ok(md) = std::fs::metadata(&p) else { return vec![] };
    if md.len() > 1_048_576 {
        return vec![];
    }
    let Ok(b) = std::fs::read(&p) else { return vec![] };
    let (mut out, mut at) = (vec![], 0usize);
    while at + 8 <= b.len() {
        let n = u64::from_le_bytes(b[at..at + 8].try_into().unwrap()) as usize;
        at += 8;
        if n > b.len() - at {
            break;
        }
        out.push(String::from_utf8_lossy(&b[at..at + n]).into_owned());
        at += n;
    }
    out
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let t = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_tree(&e.path(), &t)?;
        } else {
            std::fs::copy(e.path(), &t)?;
        }
    }
    Ok(())
}

/// A 2.7 profiles backup, run each time the title or Career Selection opens: when `version` is not yet listed in
/// `<home>/backups.txt`, copies `profiles/` to `profiles(<version>).bak/` and `steam_profiles/` to
/// `steam_profiles(<version>).bak/` (a folder that does not exist is skipped), then records the version. Returns the
/// log lines. The five `[SAVE MANAGER]` line texts are quoted in save-format.md 8.2 only in part, so only those are written.
pub fn backup_profiles(home: &Path, version: &str) -> Result<Vec<String>, Error> {
    let mut listed = backups_listed(home);
    if listed.iter().any(|v| v == version) {
        return Ok(vec![]);
    }
    let mut log = vec![];
    for dir in ["profiles", "steam_profiles"] {
        let src = home.join(dir);
        if !src.is_dir() {
            continue;
        }
        let dst = home.join(format!("{dir}({version}).bak"));
        log.push(format!("[SAVE MANAGER] Creating backup of local profiles inside '{}'", dst.display()));
        copy_tree(&src, &dst).map_err(|e| Error::Io(dst.clone(), e))?;
        log.push(format!("{dir} backup complete"));
    }
    listed.push(version.to_string());
    let mut bytes = vec![];
    for v in &listed {
        bytes.extend_from_slice(&(v.len() as u64).to_le_bytes());
        bytes.extend_from_slice(v.as_bytes());
    }
    write_atomic(&home.join("backups.txt"), &bytes)?;
    log.push("[SAVE MANAGER] Profiles backup complete".into());
    Ok(log)
}

/// Folder name the game uses for a profile name.
/// save-format-complete 1: profile folder = the name's bytes as uppercase hex.
pub fn folder_name(profile_name: &str) -> String {
    profile_name.bytes().map(|b| format!("{b:02X}")).collect()
}

/// One `game.sii` (ScsC, plain BSII or text) as a save; a text save is written back as text.
pub fn load_game_file(p: &Path) -> Result<GameSave, Error> {
    let d = read(p)?;
    if crate::from_text::is_text(&d.bytes) {
        // g_save_format 2 (save-format.md 2.5): text inside ScsC, written back as text.
        let doc = crate::from_text::to_document(&String::from_utf8_lossy(&d.bytes)).map_err(|e| Error::Text(p.to_path_buf(), e.to_string()))?;
        return Ok(GameSave::from_text(doc));
    }
    if !d.bytes.starts_with(b"BSII") {
        return Err(Error::NotBinary(p.to_path_buf()));
    }
    Ok(GameSave::new(Document::parse(&d.bytes).map_err(|e| Error::Bsii(p.to_path_buf(), e))?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn s13_1_cached_discovery_is_sha1_of_bytes_0_to_39() {
        let d = cached_discovery();
        assert_eq!(d.len(), 800);
        // SHA-1(0x00) = 5ba93c9db0cff93f52b521d7420e43f6eda2784f
        assert_eq!(d[0..20], [0x5b,0xa9,0x3c,0x9d,0xb0,0xcf,0xf9,0x3f,0x52,0xb5,0x21,0xd7,0x42,0x0e,0x43,0xf6,0xed,0xa2,0x78,0x4f]);
    }

    #[test]
    fn s13_1_new_profile_writes_discovery_and_random_stats() {
        let n = NewProfile { name: "A".into(), face: 1, male: true, map_path: "/map/usa.mbd".into() };
        let t = new_profile_text(&n, 1_796_659_578);
        let d = cached_discovery();
        for i in [0usize, 20, 799] {
            assert!(t.contains(&format!(" cached_discovery[{i}]: {}", d[i])));
        }
        assert_ne!(random_cached_stats(1), random_cached_stats(1));
        assert!(t.contains(" cached_stats: 20"));
    }

    #[test]
    fn new_profile_reads_back_and_refuses_a_second_one() {
        let dir = std::env::temp_dir().join(format!("wts-save-create-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let new = NewProfile { name: "Test Driver".into(), face: 10, male: false, map_path: "/map/usa.mbd".into() };
        let p = Profile::create(&dir, &new, 1_796_659_578).unwrap();
        assert_eq!((p.name.as_str(), p.map.as_str(), p.experience, p.brand.as_str()), ("Test Driver", "usa", 0, ""));
        assert!(p.dir.ends_with(folder_name("Test Driver")));
        assert!(p.saves().is_empty());
        // firstjob A 2.2, 2.4: the title screen reads these fields.
        assert_eq!((p.save_time, p.creation_time, p.version, p.user_data4.as_str(), p.online_user_name.as_str(), p.active_mods), (1_796_659_578, 1_796_659_578, 6, "", "", 0));
        assert_eq!(p.active_mods().unwrap(), vec![]);
        assert!(!p.input_configured());
        p.set_input_configured().unwrap();
        assert!(p.input_configured());
        assert!(matches!(Profile::create(&dir, &new, 1), Err(Error::Exists(_))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_input_writes_the_three_cvars_to_config_local() {
        let (dir, p) = temp_profile("apply-input");
        p.apply_input(2, "range_splitter").unwrap();
        let local = std::fs::read_to_string(p.dir.join("config_local.cfg")).unwrap();
        for line in ["uset g_hshifter_layout \"range_splitter\"", "uset g_trans \"2\"", "uset g_input_configured \"1\""] {
            assert!(local.lines().any(|l| l == line), "{line} missing in {local}");
        }
        assert_eq!(local.matches("g_input_configured").count(), 1);
        assert!(!std::fs::read_to_string(p.dir.join("config.cfg")).unwrap().contains("g_trans"));
        p.apply_input(0, "splitter").unwrap();
        assert_eq!((p.local_cvar("g_trans").as_deref(), p.local_cvar("g_hshifter_layout").as_deref()), (Some("0"), Some("splitter")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn temp_profile(tag: &str) -> (PathBuf, Profile) {
        let dir = std::env::temp_dir().join(format!("wts-save-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let new = NewProfile { name: "Test Driver".into(), face: 10, male: false, map_path: "/map/usa.mbd".into() };
        let p = Profile::create(&dir, &new, 1_796_659_578).unwrap();
        (dir, p)
    }

    #[test]
    fn creation_leaves_no_atomic_files_and_writes_the_new_profile_config() {
        let (dir, p) = temp_profile("atomic");
        // C 2.10a: the face and gender read back (row 16 carries them into the career).
        assert_eq!((p.face.as_str(), p.male), ("10", false));
        let names: Vec<String> = std::fs::read_dir(&p.dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert!(names.iter().all(|n| !n.ends_with(".atomic")), "{names:?}");
        let cfg = std::fs::read_to_string(p.dir.join("config.cfg")).unwrap();
        for line in ["uset g_show_tutorial_hints \"1\"", "uset g_input_configured \"0\"", "uset g_park_brake_init \"0\""] {
            assert!(cfg.contains(line), "{line}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn brand_and_company_are_stored_and_read_back() {
        let (dir, p) = temp_profile("brand");
        p.set_brand("volvo_vnr_e").unwrap();
        p.set_company("Acme Freight", "logo_3").unwrap();
        let back = Profile::open(&p.dir).unwrap();
        assert_eq!((back.brand.as_str(), back.company_name.as_str()), ("volvo_vnr_e", "Acme Freight"));
        assert_eq!(back.logo, "logo_3");
        let text = std::fs::read_to_string(p.dir.join("profile.sii")).unwrap();
        assert!(text.contains("logo: logo_3"), "stock writes the logo as a bare token");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// firstjob-complete E 5 (Branding Confirm) and E R39: a profile save stamps `save_time`; the bak is left alone.
    #[test]
    fn branding_confirm_stamps_save_time_and_leaves_the_bak() {
        let (dir, p) = temp_profile("brandstamp");
        std::fs::write(p.dir.join("profile.bak.sii"), "bak").unwrap();
        p.set_company_at("OTS Test", "logo_0", 1_796_744_470).unwrap();
        let back = Profile::open(&p.dir).unwrap();
        assert_eq!((back.save_time, back.company_name.as_str(), back.logo.as_str()), (1_796_744_470, "OTS Test", "logo_0"));
        assert_eq!(std::fs::read_to_string(p.dir.join("profile.bak.sii")).unwrap(), "bak");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A new career's first saves: user_data[7] = 1 (the tiny HQ garage), [9] = game_time - 600 (spec 9.3).
    #[test]
    fn a_game_save_refreshes_the_mirror_fields_and_adds_none() {
        let (dir, p) = temp_profile("mirror");
        let fields_before = std::fs::read_to_string(p.dir.join("profile.sii")).unwrap().lines().count();
        let m = crate::game::ProfileMirror {
            experience: 0,
            distance: 0,
            game_time: 601,
            relations: vec![62; 20],
            deliveries: 0,
            trucks: 0,
            garages_small: 1,
            garages_large: 0,
            game_minutes: 1,
            real_minutes: 0,
            truck_model: String::new(),
            models_owned: String::new(),
            trailers: 0,
        };
        p.refresh_profile(&m, 1_796_659_828).unwrap();
        let text = std::fs::read_to_string(p.dir.join("profile.sii")).unwrap();
        assert_eq!(text.lines().count(), fields_before, "no field added or removed");
        for line in [" user_data[7]: 1", " user_data[9]: 1", " customization: 601", " cached_stats[19]: 62", " save_time: 1796659828", " user_data[20]: 0"] {
            assert!(text.lines().any(|l| l == line), "missing {line}");
        }
        // customization keeps the largest game time any save had
        p.refresh_profile(&crate::game::ProfileMirror { game_time: 500, ..m }, 1_796_660_000).unwrap();
        assert!(std::fs::read_to_string(p.dir.join("profile.sii")).unwrap().contains(" customization: 601"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// firstjob-complete E R39: the profile save stamps `creation_time` only when it is -1.
    #[test]
    fn a_profile_save_stamps_creation_time_only_when_unset() {
        let (dir, p) = temp_profile("ctime");
        let m = crate::game::ProfileMirror { experience: 0, distance: 0, game_time: 600, relations: vec![62; 20], deliveries: 0, trucks: 0, garages_small: 0, garages_large: 0, game_minutes: 0, real_minutes: 0, truck_model: String::new(), models_owned: String::new(), trailers: 0 };
        let before = Profile::open(&p.dir).unwrap().creation_time;
        p.refresh_profile(&m, before as u64 + 100).unwrap();
        assert_eq!(Profile::open(&p.dir).unwrap().creation_time, before, "a set creation_time stays");
        let path = p.dir.join("profile.sii");
        let text = std::fs::read_to_string(&path).unwrap().replace(&format!(" creation_time: {before}"), " creation_time: -1");
        std::fs::write(&path, text).unwrap();
        p.refresh_profile(&m, 1_796_700_000).unwrap();
        let after = Profile::open(&p.dir).unwrap();
        assert_eq!((after.creation_time, after.save_time), (1_796_700_000, 1_796_700_000));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn active_mods_replaced_in_place() {

        let text = "SiiNunit\n{\nuser_profile : _nameless.1 {\n face: empty\n active_mods: 1\n active_mods[0]: \"old|Old\"\n version: 6\n}\n\n}\n";
        let new = with_active_mods(text, &[("a".into(), "A one".into()), ("b".into(), "B".into())]).unwrap();
        assert!(new.contains(" active_mods: 2\n active_mods[0]: \"a|A one\"\n active_mods[1]: \"b|B\"\n version: 6\n"), "{new}");
        assert!(!new.contains("old"));
        assert_eq!(with_active_mods(&new, &[]).unwrap(), text.replace(" active_mods: 1\n active_mods[0]: \"old|Old\"\n", " active_mods: 0\n"));
        assert!(with_active_mods("SiiNunit\n{\n}\n", &[]).is_none());
    }

    /// A 2.3: cvars of `config.cfg` read (last wins) and set in place.
    #[test]
    fn cvars_read_and_set() {
        let dir = std::env::temp_dir().join(format!("ots-cvar-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let p = Profile::create(&dir, &NewProfile { name: "Cv".into(), face: 10, male: false, map_path: "/map/usa.mbd".into() }, 1_796_659_578).unwrap();
        assert_eq!(p.cvar("g_last_played_hours"), None);
        p.set_cvar("g_last_played_hours", "499110").unwrap();
        p.set_cvar("g_last_played_hours", "499111").unwrap();
        assert_eq!(p.cvar("g_last_played_hours").as_deref(), Some("499111"));
        assert_eq!(p.cvar("g_input_configured").as_deref(), Some("0"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod backup_tests {
    use super::*;

    /// firstjob-complete A 2.7: copy once per version; `backups.txt` = 8-byte length + text (17 bytes for `1.62.2.2s`).
    #[test]
    fn backup_runs_once_per_version() {
        let home = std::env::temp_dir().join(format!("wts-save-backup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join("profiles/4B6B/save")).unwrap();
        std::fs::write(home.join("profiles/4B6B/profile.sii"), "x").unwrap();
        let log = backup_profiles(&home, "1.62.2.2s").unwrap();
        assert!(!log.is_empty());
        assert_eq!(std::fs::read_to_string(home.join("profiles(1.62.2.2s).bak/4B6B/profile.sii")).unwrap(), "x");
        assert_eq!(std::fs::read(home.join("backups.txt")).unwrap().len(), 17);
        assert_eq!(backups_listed(&home), ["1.62.2.2s"]);
        assert!(backup_profiles(&home, "1.62.2.2s").unwrap().is_empty());
        backup_profiles(&home, "9.9").unwrap();
        assert_eq!(backups_listed(&home), ["1.62.2.2s", "9.9"]);
        let _ = std::fs::remove_dir_all(&home);
    }

    /// save-format-complete 14 (measured 12-12): `economy.relations` must equal the profile's `cached_stats` in length too, so a
    /// hand-made profile without them gets 20 bytes before the first save, and a second call keeps them.
    #[test]
    fn s14_legacy_profile_gets_cached_stats_once() {
        let dir = std::env::temp_dir().join(format!("wts-save-legacy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("profile.sii"), "SiiNunit\r\n{\r\nuser_profile : _nameless.1 {\r\n face: 0\r\n cached_stats: 0\r\n profile_name: \"T\"\r\n}\r\n\r\n}\r\n").unwrap();
        let p = Profile::open(&dir).unwrap();
        let a = p.ensure_cached_stats().unwrap();
        let text = std::fs::read_to_string(dir.join("profile.sii")).unwrap();
        assert_eq!(text.matches("cached_stats").count(), 21);
        assert!(text.contains("profile_name: \"T\"") && text.contains(" cached_stats: 20\r\n"));
        assert_eq!(p.ensure_cached_stats().unwrap(), a);
        assert_eq!(Profile::open(&dir).unwrap().cached_stats, a);
        let _ = std::fs::remove_dir_all(&dir);
    }
    fn legacy_dir(tag: &str, stats: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wts-save-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("profile.sii"), format!("SiiNunit\r\n{{\r\nuser_profile : _nameless.1 {{\r\n face: 0\r\n{stats}\r\n profile_name: \"T\"\r\n}}\r\n\r\n}}\r\n")).unwrap();
        dir
    }

    /// Finding 3: a wrong-length array is an error the caller reports, and the file is left as it was.
    #[test]
    fn s14_wrong_length_cached_stats_is_an_error_and_the_file_is_untouched() {
        let stats = " cached_stats: 3\r\n cached_stats[0]: 1\r\n cached_stats[1]: 2\r\n cached_stats[2]: 3";
        let dir = legacy_dir("badlen", stats);
        let before = std::fs::read(dir.join("profile.sii")).unwrap();
        let p = Profile::open(&dir).unwrap();
        let e = p.ensure_cached_stats().expect_err("3 entries is not a cached_stats");
        assert!(e.to_string().contains("3 entries"), "{e}");
        assert_eq!(std::fs::read(dir.join("profile.sii")).unwrap(), before);
        assert!(!dir.join("profile.sii.bak").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Finding 3: filling an empty array keeps the old file as `profile.sii.bak`.
    #[test]
    fn s14_filling_cached_stats_writes_a_backup() {
        let dir = legacy_dir("bak", " cached_stats: 0");
        let before = std::fs::read(dir.join("profile.sii")).unwrap();
        Profile::open(&dir).unwrap().ensure_cached_stats().unwrap();
        assert_eq!(std::fs::read(dir.join("profile.sii.bak")).unwrap(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Finding 5: the fallback seed is not the process id alone.
    #[test]
    fn fallback_seed_differs_between_calls() {
        assert_ne!(fallback_seed(), fallback_seed());
    }
}
