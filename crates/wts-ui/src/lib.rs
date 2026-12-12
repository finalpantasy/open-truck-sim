//! Menus and tool panels with egui, drawn through the renderer's overlay.
//!
//! egui runs on the main thread and only while something is on screen: with every screen closed
//! [`Ui::frame`] returns at once, so the driving frame pays nothing. Its output (triangles and font
//! texture changes) goes to [`wts_render::overlay::Overlay::mesh`] and
//! [`wts_render::overlay::Overlay::replace_atlas`]; the overlay draws it after the dashboard, in the
//! swapchain pass and in `draw_on_frame` pictures. The stock-look driving HUD stays ours and is not
//! drawn with egui.
//!
//! Data in and out is plain structs ([`DebugInfo`], [`Settings`], [`MarketRow`], [`Profiles`]):
//! the game fills them, the screens read and edit them, and nothing here depends on the game.
//!
//! egui allocates a few vectors per frame (shapes, meshes). That is accepted for menus and for the
//! debug window; `docs/research/bevy-crates.md` row 1 has the reasoning. The cost is measured in
//! `run/done/claude-ots-egui-ui.md`.

pub mod hud_rules;
mod input;
mod paint;
mod screens;
mod stubs;

pub use screens::{DebugInfo, Screen};
pub use stubs::{Economy, ProfileEntry, Profiles};

use wts_input::Action;
use wts_render::Renderer;
use wts_render::overlay::Overlay;

/// One job offer as the market lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct MarketRow {
    pub cargo: String,
    pub units: u32,
    pub mass_kg: f32,
    pub from: String,
    pub to: String,
    pub trailer: String,
    /// Kilometres of the map's own scale (what the pay counts).
    pub km: f64,
    pub pay: f64,
    /// `ots play` can draw the trailer.
    pub drawn: bool,
}

/// Graphics options the settings screen edits. The game applies what it can.
#[derive(Debug, Clone, PartialEq)]
pub struct Graphics {
    pub vsync: bool,
    /// Scales the draw distance, 0.5 to 1.5.
    pub view_distance: f32,
    pub ssao: bool,
    /// 0 off, 1 low, 2 high.
    pub shadows: u8,
    /// Shadow pipeline quality: 0 stock, 1 stable, 2 soft (PCSS), 3 ultra (4K + PCSS + contact shadows).
    pub shadow_mode: u8,
}

/// Sound options.
#[derive(Debug, Clone, PartialEq)]
pub struct Sound {
    pub master: f32,
    pub engine: f32,
    pub world: f32,
    pub muted: bool,
}

/// Units shown in the menus and on the dashboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Units {
    Metric,
    Imperial,
}

/// One rebindable keyboard action.
#[derive(Debug, Clone, PartialEq)]
pub struct KeyRow {
    pub label: &'static str,
    pub action: Action,
    /// `winit` `KeyCode` name, as the bindings text spells it.
    pub key: String,
}

/// Everything the settings screen edits.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub graphics: Graphics,
    pub sound: Sound,
    pub units: Units,
    pub keys: Vec<KeyRow>,
}

/// The actions the settings screen can rebind, in the order it lists them.
pub const REBINDABLE: [(&str, Action); 8] = [
    ("Throttle", Action::Throttle),
    ("Brake", Action::Brake),
    ("Steer left", Action::SteerLeft),
    ("Steer right", Action::SteerRight),
    ("Gear up", Action::GearUp),
    ("Gear down", Action::GearDown),
    ("Next camera", Action::CameraNext),
    ("Parking brake", Action::ParkingBrake),
];

impl Settings {
    /// Defaults, with the key rows read from `bindings` (the first keyboard binding of each action).
    pub fn from_bindings(bindings: &wts_input::Bindings) -> Settings {
        let keys = REBINDABLE
            .iter()
            .map(|&(label, action)| {
                let key = bindings.bindings.iter().find(|b| b.action == action && b.kind == wts_input::SourceKind::Key).map_or_else(|| "(none)".to_string(), |b| b.source.clone());
                KeyRow { label, action, key }
            })
            .collect();
        Settings { graphics: Graphics { vsync: false, view_distance: 1.0, ssao: true, shadows: 2, shadow_mode: 0 }, sound: Sound { master: 0.8, engine: 0.8, world: 0.8, muted: false }, units: Units::Imperial, keys }
    }
}

/// What the menus ask the game to do. Taken with [`Ui::take_requests`].
#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    Quit,
    /// A key row was rebound: apply with `InputMapper::rebind_key`.
    Rebind(Action, String),
    /// Settings changed (the whole struct is in [`Ui::settings`]).
    SettingsChanged,
    /// Stubs the saves and economy lanes fill: continue the last save, load slot, new profile.
    Continue,
    Load(usize),
    NewProfile(String),
    /// The market's row was chosen.
    TakeJob(usize),
}

/// The egui host: context, input, screens and the painter's state.
pub struct Ui {
    ctx: egui::Context,
    input: input::InputState,
    painter: paint::Painter,
    screens: screens::State,
    /// Settings the screens edit.
    pub settings: Settings,
    /// Profile list for the main menu (filled by the saves lane).
    pub profiles: Profiles,
    /// Economy numbers for the main menu and the market (filled by the economy lane).
    pub economy: Economy,
    market: Vec<MarketRow>,
    requests: Vec<Request>,
}

impl Ui {
    pub fn new(settings: Settings) -> Ui {
        let ctx = egui::Context::default();
        ctx.set_visuals(screens::visuals());
        Ui { ctx, input: input::InputState::default(), painter: paint::Painter::default(), screens: screens::State::default(), settings, profiles: Profiles::default(), economy: Economy::default(), market: Vec::new(), requests: Vec::new() }
    }

    /// The screen on top (none: nothing is drawn and [`Ui::frame`] costs nothing).
    pub fn screen(&self) -> Screen {
        self.screens.top()
    }

    /// Opens a screen, or closes the one open (`Screen::None`).
    pub fn show(&mut self, s: Screen) {
        self.screens.show(s);
    }

    /// Opens the settings screen on a tab ("graphics", "sound", "controls", "units").
    pub fn show_settings_tab(&mut self, tab: &str) {
        self.screens.open_tab(tab);
    }

    /// The debug window on or off.
    pub fn toggle_debug(&mut self) {
        self.screens.debug = !self.screens.debug;
    }

    /// The main menu on or off (Escape inside it goes back one screen).
    pub fn toggle_menu(&mut self) {
        let s = if self.screens.top() == Screen::None { Screen::Main } else { Screen::None };
        self.screens.show(s);
    }

    pub fn set_market(&mut self, rows: Vec<MarketRow>) {
        self.market = rows;
        self.screens.market_loaded = true;
    }

    /// Anything of ours is on screen.
    pub fn visible(&self) -> bool {
        self.screens.debug || self.screens.top() != Screen::None
    }

    /// The menus want the keyboard: a full screen is open, a text field is focused or a key is being captured.
    /// The game's own key handling stands back while this is true.
    pub fn wants_keyboard(&self) -> bool {
        self.screens.top() != Screen::None || self.screens.capture.is_some() || (self.screens.debug && self.ctx.egui_wants_keyboard_input())
    }

    /// A text field has the focus or a key is being captured: the menu's own shortcuts stand back.
    pub fn wants_keyboard_text(&self) -> bool {
        self.screens.capture.is_some() || self.ctx.egui_wants_keyboard_input()
    }

    /// The pointer is over a window of ours (the game ignores the mouse then).
    pub fn wants_pointer(&self) -> bool {
        self.visible() && (self.screens.top() != Screen::None || self.ctx.egui_wants_pointer_input() || self.ctx.is_pointer_over_egui())
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Requests made since the last call.
    pub fn take_requests(&mut self) -> Vec<Request> {
        std::mem::take(&mut self.requests)
    }

    /// A window event, before the game sees it. Returns true when a menu used it.
    pub fn window_event(&mut self, event: &winit::event::WindowEvent) -> bool {
        // A key being captured for rebinding is ours before anything else.
        if let winit::event::WindowEvent::KeyboardInput { event: k, .. } = event
            && k.state == winit::event::ElementState::Pressed
            && !k.repeat
            && let winit::keyboard::PhysicalKey::Code(code) = k.physical_key
            && let Some(row) = self.screens.capture.take()
        {
            if code != winit::keyboard::KeyCode::Escape {
                let name = format!("{code:?}");
                if let Some(r) = self.settings.keys.get_mut(row) {
                    r.key = name.clone();
                    self.requests.push(Request::Rebind(r.action, name));
                    self.requests.push(Request::SettingsChanged);
                }
            }
            return true;
        }
        if !self.visible() {
            self.input.track(event);
            return false;
        }
        self.input.feed(event);
        match event {
            winit::event::WindowEvent::KeyboardInput { event: k, .. } if k.state == winit::event::ElementState::Pressed && !k.repeat => {
                if let winit::keyboard::PhysicalKey::Code(winit::keyboard::KeyCode::Escape) = k.physical_key
                    && self.screens.top() != Screen::None
                {
                    self.screens.back();
                    return true;
                }
                self.wants_keyboard()
            }
            // A release always reaches the game, or a key held while the menu opened would stay down.
            winit::event::WindowEvent::KeyboardInput { .. } => false,
            winit::event::WindowEvent::CursorMoved { .. } | winit::event::WindowEvent::MouseInput { .. } | winit::event::WindowEvent::MouseWheel { .. } => self.wants_pointer(),
            _ => false,
        }
    }

    /// Builds the frame's screens and adds them to the overlay (after the dashboard, before `present_with`).
    /// `window` is the window size in pixels, `dt` the frame time in seconds.
    pub fn frame(&mut self, overlay: &mut Overlay, r: &mut Renderer, window: (u32, u32), dt: f32, info: &DebugInfo) -> anyhow::Result<()> {
        if !self.visible() || window.0 == 0 || window.1 == 0 {
            return Ok(());
        }
        wts_trace::zone!("ui frame");
        self.screens.note_frame(info);
        let ppp = (window.1 as f32 / 1080.0).clamp(1.0, 2.5);
        let raw = self.input.raw(window, ppp, dt);
        let out = {
            wts_trace::zone!("ui egui pass");
            let Ui { ctx, screens, settings, profiles, economy, market, requests, .. } = self;
            ctx.run_pass(raw, |ctx| screens.draw(ctx, info, settings, profiles, economy, market, requests))
        };
        self.painter.paint(&self.ctx, overlay, r, window, ppp, out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One pass of the screens with no renderer: the primitives egui would hand the painter.
    fn primitives(screen: Screen) -> Vec<egui::ClippedPrimitive> {
        let mut ui = Ui::new(Settings::from_bindings(&wts_input::Bindings::default()));
        ui.show(screen);
        let raw = ui.input.raw((1280, 720), 1.0, 0.016);
        let out = {
            let Ui { ctx, screens, settings, profiles, economy, market, requests, .. } = &mut ui;
            ctx.run_pass(raw, |ctx| screens.draw(ctx, &DebugInfo::default(), settings, profiles, economy, market, requests))
        };
        let mut out = out;
        let shapes = std::mem::take(&mut out.shapes);
        out.textures_delta.clear();
        ui.ctx.tessellate(shapes, out.pixels_per_point)
    }

    #[test]
    fn a_full_screen_dims_the_whole_window() {
        let prims = primitives(Screen::Main);
        let dim = prims.iter().any(|p| matches!(&p.primitive, egui::epaint::Primitive::Mesh(m) if m.vertices.iter().any(|v| v.color.a() == 150) && m.vertices.iter().any(|v| v.pos.x >= 1279.0 && v.pos.y >= 719.0)));
        assert!(dim, "no mesh with the dim colour over the window; {} primitives", prims.len());
    }

    #[test]
    fn no_screen_paints_nothing() {
        assert!(primitives(Screen::None).is_empty());
    }
}
