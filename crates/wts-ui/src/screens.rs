//! The screens: debug window, main menu, settings and job market. Pure egui; no renderer here.

use egui::{Align2, Color32, Context, RichText, Vec2};

use crate::{Economy, MarketRow, Profiles, Request, Settings, Units};

/// A full screen of the menus. `None` is the game itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Screen {
    #[default]
    None,
    Main,
    Settings,
    Market,
}

/// What the debug window shows, filled by the game each frame.
#[derive(Debug, Clone, Copy, Default)]
pub struct DebugInfo {
    pub frame_ms: f32,
    pub gpu_ms: f32,
    pub overlay_quads: u32,
    pub overlay_dropped: u64,
}

const HISTORY: usize = 180;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Tab {
    #[default]
    Graphics,
    Sound,
    Controls,
    Units,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Sort {
    #[default]
    Pay,
    Distance,
    Cargo,
}

pub struct State {
    pub debug: bool,
    stack: Vec<Screen>,
    /// The key row waiting for a key press (settings, controls).
    pub capture: Option<usize>,
    pub market_loaded: bool,
    history: [f32; HISTORY],
    at: usize,
    tab: Tab,
    sort: Sort,
    selected: Option<usize>,
    new_profile: String,
    note: String,
}

impl Default for State {
    fn default() -> Self {
        State { debug: false, stack: Vec::new(), capture: None, market_loaded: false, history: [0.0; HISTORY], at: 0, tab: Tab::default(), sort: Sort::default(), selected: None, new_profile: String::new(), note: String::new() }
    }
}

pub fn visuals() -> egui::Visuals {
    let mut v = egui::Visuals::dark();
    let accent = Color32::from_rgb(232, 142, 36);
    v.selection.bg_fill = accent.gamma_multiply(0.55);
    v.hyperlink_color = accent;
    v.window_fill = Color32::from_rgba_unmultiplied(22, 24, 28, 238);
    v.panel_fill = v.window_fill;
    v.widgets.hovered.bg_fill = accent.gamma_multiply(0.45);
    v.widgets.active.bg_fill = accent.gamma_multiply(0.7);
    v
}

impl State {
    pub fn top(&self) -> Screen {
        self.stack.last().copied().unwrap_or(Screen::None)
    }

    pub fn show(&mut self, s: Screen) {
        self.stack.clear();
        self.capture = None;
        if s != Screen::None {
            self.stack.push(s);
        }
    }

    pub fn back(&mut self) {
        self.capture = None;
        self.stack.pop();
    }

    fn push(&mut self, s: Screen) {
        self.stack.push(s);
    }

    pub fn note_frame(&mut self, info: &DebugInfo) {
        self.history[self.at % HISTORY] = info.frame_ms;
        self.at += 1;
    }

    pub fn draw(&mut self, ctx: &Context, info: &DebugInfo, settings: &mut Settings, profiles: &mut Profiles, economy: &mut Economy, market: &[MarketRow], req: &mut Vec<Request>) {
        let top = self.top();
        if top != Screen::None {
            // Dim the game behind a full screen.
            let rect = ctx.viewport_rect();
            ctx.layer_painter(egui::LayerId::background()).rect_filled(rect, 0.0, Color32::from_black_alpha(150));
        }
        match top {
            Screen::None => {}
            Screen::Main => self.main_menu(ctx, profiles, economy, req),
            Screen::Settings => self.settings(ctx, settings, req),
            Screen::Market => self.market(ctx, settings.units, economy, market, req),
        }
        if self.debug {
            self.debug_window(ctx, info);
        }
    }

    fn main_menu(&mut self, ctx: &Context, profiles: &mut Profiles, economy: &Economy, req: &mut Vec<Request>) {
        egui::Window::new("Open Truck Sim").anchor(Align2::CENTER_CENTER, Vec2::ZERO).collapsible(false).resizable(false).show(ctx, |ui| {
            ui.set_min_width(340.0);
            ui.vertical_centered_justified(|ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.spacing_mut().button_padding = Vec2::new(12.0, 8.0);
                let current = profiles.current.and_then(|i| profiles.list.get(i));
                match current {
                    Some(p) => ui.label(RichText::new(format!("{}  ({})", p.name, if p.last_save.is_empty() { "no save yet" } else { &p.last_save })).strong()),
                    None => ui.label(RichText::new("No profile loaded").weak()),
                };
                if let Some(m) = economy.money {
                    ui.label(format!("Bank {m:.0}   level {}   xp {}", economy.level.unwrap_or(0), economy.xp.unwrap_or(0)));
                }
                if ui.add_enabled(current.is_some(), egui::Button::new("Continue")).clicked() {
                    req.push(Request::Continue);
                }
                ui.collapsing("Load", |ui| {
                    if profiles.list.is_empty() {
                        ui.label(RichText::new("No profiles found (the saves lane fills this list)").weak());
                    }
                    for (pi, p) in profiles.list.iter().enumerate() {
                        ui.label(RichText::new(&p.name).strong());
                        for (si, s) in p.slots.iter().enumerate() {
                            if ui.button(s).clicked() {
                                profiles.current = Some(pi);
                                req.push(Request::Load(si));
                            }
                        }
                    }
                });
                ui.collapsing("New profile", |ui| {
                    ui.text_edit_singleline(&mut self.new_profile);
                    if ui.add_enabled(!self.new_profile.trim().is_empty(), egui::Button::new("Create")).clicked() {
                        req.push(Request::NewProfile(self.new_profile.trim().to_string()));
                        self.note = format!("Profile \"{}\" requested", self.new_profile.trim());
                        self.new_profile.clear();
                    }
                });
                if ui.button("Job market").clicked() {
                    self.push(Screen::Market);
                }
                if ui.button("Settings").clicked() {
                    self.push(Screen::Settings);
                }
                if ui.button("Quit").clicked() {
                    req.push(Request::Quit);
                }
                if !self.note.is_empty() {
                    ui.label(RichText::new(&self.note).weak());
                }
                ui.label(RichText::new("Esc closes").weak().small());
            });
        });
    }

    fn settings(&mut self, ctx: &Context, s: &mut Settings, req: &mut Vec<Request>) {
        let before = (s.graphics.clone(), s.sound.clone(), s.units);
        let mut back = false;
        egui::Window::new("Settings").anchor(Align2::CENTER_CENTER, Vec2::ZERO).collapsible(false).resizable(false).show(ctx, |ui| {
            ui.set_min_width(480.0);
            ui.horizontal(|ui| {
                for (t, name) in [(Tab::Graphics, "Graphics"), (Tab::Sound, "Sound"), (Tab::Controls, "Controls"), (Tab::Units, "Units")] {
                    ui.selectable_value(&mut self.tab, t, name);
                }
            });
            ui.separator();
            match self.tab {
                Tab::Graphics => {
                    ui.checkbox(&mut s.graphics.vsync, "Wait for the display (vsync)");
                    ui.add(egui::Slider::new(&mut s.graphics.view_distance, 0.5..=1.5).text("View distance"));
                    ui.checkbox(&mut s.graphics.ssao, "Ambient occlusion");
                    egui::ComboBox::from_label("Shadows").selected_text(["Off", "Low", "High"][usize::from(s.graphics.shadows.min(2))]).show_ui(ui, |ui| {
                        for (i, n) in ["Off", "Low", "High"].iter().enumerate() {
                            ui.selectable_value(&mut s.graphics.shadows, i as u8, *n);
                        }
                    });
                    egui::ComboBox::from_label("Shadow quality").selected_text(["Stock", "Stable", "Soft (PCSS)", "Ultra"][usize::from(s.graphics.shadow_mode.min(3))]).show_ui(ui, |ui| {
                        for (i, n) in ["Stock", "Stable", "Soft (PCSS)", "Ultra"].iter().enumerate() {
                            ui.selectable_value(&mut s.graphics.shadow_mode, i as u8, *n);
                        }
                    });
                }
                Tab::Sound => {
                    ui.checkbox(&mut s.sound.muted, "Mute");
                    ui.add(egui::Slider::new(&mut s.sound.master, 0.0..=1.0).text("Master"));
                    ui.add(egui::Slider::new(&mut s.sound.engine, 0.0..=1.0).text("Engine"));
                    ui.add(egui::Slider::new(&mut s.sound.world, 0.0..=1.0).text("World"));
                }
                Tab::Controls => {
                    ui.label(RichText::new("Click a key, then press the new one (Esc cancels)").weak());
                    egui::Grid::new("keys").num_columns(2).spacing([24.0, 6.0]).show(ui, |ui| {
                        for (i, row) in s.keys.iter().enumerate() {
                            ui.label(row.label);
                            let waiting = self.capture == Some(i);
                            let text = if waiting { "press a key...".to_string() } else { row.key.clone() };
                            if ui.add_sized([140.0, 24.0], egui::Button::new(text).selected(waiting)).clicked() {
                                self.capture = Some(i);
                            }
                            ui.end_row();
                        }
                    });
                }
                Tab::Units => {
                    ui.radio_value(&mut s.units, Units::Imperial, "Imperial (mph, miles, lb)");
                    ui.radio_value(&mut s.units, Units::Metric, "Metric (km/h, km, kg)");
                }
            }
            ui.separator();
            if ui.button("Back").clicked() {
                back = true;
            }
        });
        if back {
            self.back();
        }
        if before != (s.graphics.clone(), s.sound.clone(), s.units) {
            req.push(Request::SettingsChanged);
        }
    }

    fn market(&mut self, ctx: &Context, units: Units, economy: &Economy, rows: &[MarketRow], req: &mut Vec<Request>) {
        let mut back = false;
        egui::Window::new("Job market").anchor(Align2::CENTER_CENTER, Vec2::ZERO).collapsible(false).resizable(false).show(ctx, |ui| {
            ui.set_min_width(860.0);
            ui.horizontal(|ui| {
                ui.label("Sort by");
                for (s, n) in [(Sort::Pay, "Pay"), (Sort::Distance, "Distance"), (Sort::Cargo, "Cargo")] {
                    ui.selectable_value(&mut self.sort, s, n);
                }
                if let Some(m) = economy.money {
                    ui.separator();
                    ui.label(format!("Bank {m:.0}"));
                }
                ui.separator();
                ui.label(format!("{} offers", rows.len()));
            });
            ui.separator();
            if rows.is_empty() {
                ui.label(RichText::new(if self.market_loaded { "No offers in this city" } else { "Offers are not loaded (start without --job so the list is read)" }).weak());
            }
            let mut order: Vec<usize> = (0..rows.len()).collect();
            match self.sort {
                Sort::Pay => order.sort_by(|&a, &b| rows[b].pay.total_cmp(&rows[a].pay)),
                Sort::Distance => order.sort_by(|&a, &b| rows[a].km.total_cmp(&rows[b].km)),
                Sort::Cargo => order.sort_by(|&a, &b| rows[a].cargo.cmp(&rows[b].cargo)),
            }
            let (dist_unit, mass_unit, dist_k, mass_k) = match units {
                Units::Metric => ("km", "kg", 1.0, 1.0),
                Units::Imperial => ("mi", "lb", 1.0 / 1.609_344, 2.204_623),
            };
            egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                egui::Grid::new("offers").striped(true).num_columns(6).spacing([18.0, 4.0]).show(ui, |ui| {
                    for h in ["Cargo", "From", "To", "Load", "Distance", "Pay"] {
                        ui.label(RichText::new(h).strong());
                    }
                    ui.end_row();
                    for &i in &order {
                        let r = &rows[i];
                        let sel = self.selected == Some(i);
                        let cargo = if r.drawn { r.cargo.clone() } else { format!("{} (no trailer model yet)", r.cargo) };
                        if ui.selectable_label(sel, cargo).clicked() {
                            self.selected = Some(i);
                        }
                        ui.label(&r.from);
                        ui.label(&r.to);
                        ui.label(format!("{} x {:.0} {mass_unit}", r.units, f64::from(r.mass_kg) * mass_k));
                        ui.label(format!("{:.1} {dist_unit}", r.km * dist_k));
                        ui.label(format!("{:.0}", r.pay));
                        ui.end_row();
                    }
                });
            });
            ui.separator();
            ui.horizontal(|ui| {
                if ui.add_enabled(self.selected.is_some_and(|i| i < rows.len()), egui::Button::new("Set as GPS Destination")).clicked()
                    && let Some(i) = self.selected
                {
                    req.push(Request::TakeJob(i));
                }
                if ui.button("Back").clicked() {
                    back = true;
                }
            });
        });
        if back {
            self.back();
        }
    }

    fn debug_window(&mut self, ctx: &Context, info: &DebugInfo) {
        egui::Window::new("Debug").default_pos([16.0, 16.0]).resizable(false).show(ctx, |ui| {
            let n = self.at.min(HISTORY);
            let (sum, worst) = self.history[..n].iter().fold((0.0f32, 0.0f32), |(s, w), &v| (s + v, w.max(v)));
            let mean = if n > 0 { sum / n as f32 } else { 0.0 };
            ui.label(format!("frame {:.2} ms  ({:.0} fps)   mean {:.2}   worst {:.2}", info.frame_ms, 1000.0 / info.frame_ms.max(1e-3), mean, worst));
            ui.label(format!("GPU {:.2} ms   overlay quads {}   dropped {}", info.gpu_ms, info.overlay_quads, info.overlay_dropped));
            let (rect, _) = ui.allocate_exact_size(Vec2::new(300.0, 56.0), egui::Sense::hover());
            let p = ui.painter_at(rect);
            p.rect_filled(rect, 2.0, Color32::from_black_alpha(120));
            let top = (worst * 1.1).max(8.0);
            let pts: Vec<egui::Pos2> = (0..n).map(|k| {
                let v = self.history[(self.at + HISTORY - n + k) % HISTORY];
                egui::pos2(rect.left() + rect.width() * k as f32 / HISTORY as f32, rect.bottom() - rect.height() * (v / top).min(1.0))
            }).collect();
            p.add(egui::Shape::line(pts, egui::Stroke::new(1.5, Color32::from_rgb(232, 142, 36))));
            ui.label(RichText::new("` debug   Insert menu   Esc back").weak().small());
        });
    }
}

impl State {
    /// Opens settings on a tab ("graphics", "sound", "controls", "units"); anything else keeps the tab.
    pub fn open_tab(&mut self, name: &str) {
        self.tab = match name {
            "graphics" => Tab::Graphics,
            "sound" => Tab::Sound,
            "controls" => Tab::Controls,
            "units" => Tab::Units,
            _ => self.tab,
        };
        self.show(Screen::Settings);
    }
}
