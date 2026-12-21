//! Dockable, lockable on-screen touch modifier bar, transport controls, and radial quick-menu
//! for tablet editing in EffectCraft.
//!
//! - Automatically hides and clears virtual modifiers as soon as an external hardware keyboard is
//!   detected, releasing 100% of the viewport back to the workspace.
//! - Can be docked as a native application panel on any screen edge (`Bottom`, `Left`, `Right`,
//!   `Top`) or floated freely (`Floating`), and **locked** in place like a permanent panel.
//! - Persists dock edge, lock state, collapsed state, transport toggle, and floating origin to disk.
//! - Includes a Procreate-style radial quick-menu triggered by a 4-finger tap or the `MENU` button.

use std::f32::consts::TAU;
use std::path::Path;
use std::time::{Duration, Instant};

use egui::{Align2, Color32, CornerRadius, Event, Key, Modifiers, Order, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};

use crate::EffectcraftApp;
use crate::theme::Tokens;

const LATCH_TAP_MAX: Duration = Duration::from_millis(260);
const DOCK_BAR_THICKNESS_H: f32 = 42.0;
const DOCK_BAR_THICKNESS_H_EXPANDED: f32 = 78.0;
const DOCK_BAR_THICKNESS_V: f32 = 62.0;
const DOCK_BAR_THICKNESS_V_EXPANDED: f32 = 114.0;
const DOCK_BAR_COLLAPSED: f32 = 26.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TouchDockMode {
    #[default]
    Bottom,
    Left,
    Right,
    Top,
    Floating,
}

impl TouchDockMode {
    pub fn next(self) -> Self {
        match self {
            Self::Bottom => Self::Left,
            Self::Left => Self::Right,
            Self::Right => Self::Top,
            Self::Top => Self::Floating,
            Self::Floating => Self::Bottom,
        }
    }

    pub fn is_vertical(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bottom => "bottom",
            Self::Left => "left",
            Self::Right => "right",
            Self::Top => "top",
            Self::Floating => "floating",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.trim() {
            "left" => Self::Left,
            "right" => Self::Right,
            "top" => Self::Top,
            "floating" => Self::Floating,
            _ => Self::Bottom,
        }
    }

    pub fn tooltip(self) -> &'static str {
        match self {
            Self::Bottom => "Docked: Bottom (tap to move)",
            Self::Left => "Docked: Left (tap to move)",
            Self::Right => "Docked: Right (tap to move)",
            Self::Top => "Docked: Top (tap to move)",
            Self::Floating => "Floating (tap to dock)",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModSlot {
    #[default]
    Off,
    Held,
    Latched,
}

impl ModSlot {
    pub fn active(self) -> bool {
        !matches!(self, Self::Off)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueuedAction {
    Undo,
    Redo,
    Escape,
    SpaceToggle,
    StepBackFrame,
    StepForwardFrame,
    EasyEase,
    SplitLayer,
    FitComp,
    DeleteSelection,
}

#[derive(Clone, Debug)]
pub struct TouchModifiersState {
    pub visible: bool,
    pub dock_mode: TouchDockMode,
    pub locked: bool,
    pub hardware_keyboard_connected: bool,
    pub show_transport: bool,
    pub compact: bool,
    pub radial_open: bool,
    pub radial_pos: Option<Pos2>,
    pub shift: ModSlot,
    pub alt: ModSlot,
    pub ctrl: ModSlot,
    pub space_held: bool,
    pub queued_actions: Vec<QueuedAction>,
    pub haptic_requests: Vec<i32>,
    pub font_folder_requested: bool,
    pub link_action_requested: Option<i32>,
    pub link_menu_open: bool,
    pub origin: Option<Pos2>,
    pub collapsed: bool,
    pub dirty: bool,
    shift_down_at: Option<Instant>,
    alt_down_at: Option<Instant>,
    ctrl_down_at: Option<Instant>,
    was_virtual_mods: Modifiers,
}

impl Default for TouchModifiersState {
    fn default() -> Self {
        Self {
            visible: false,
            dock_mode: TouchDockMode::Bottom,
            locked: false,
            hardware_keyboard_connected: false,
            show_transport: false,
            compact: false,
            radial_open: false,
            radial_pos: None,
            shift: ModSlot::Off,
            alt: ModSlot::Off,
            ctrl: ModSlot::Off,
            space_held: false,
            queued_actions: Vec::new(),
            haptic_requests: Vec::new(),
            font_folder_requested: false,
            link_action_requested: None,
            link_menu_open: false,
            origin: None,
            collapsed: false,
            dirty: false,
            shift_down_at: None,
            alt_down_at: None,
            ctrl_down_at: None,
            was_virtual_mods: Modifiers::NONE,
        }
    }
}

impl TouchModifiersState {
    /// Whether the modifier bar should be displayed on screen right now.
    /// Automatically hides whenever an external physical keyboard is connected.
    pub fn is_shown(&self) -> bool {
        self.visible && !self.hardware_keyboard_connected
    }

    /// Update external hardware keyboard presence. When a physical keyboard is detected, all
    /// virtual modifiers are cleared so nothing sticks during hardware typing.
    pub fn set_hardware_keyboard(&mut self, connected: bool) {
        if connected && !self.hardware_keyboard_connected {
            self.clear_all();
        }
        self.hardware_keyboard_connected = connected;
    }

    /// Toggle the radial quick-menu at `pos`.
    pub fn toggle_radial(&mut self, pos: Pos2) {
        if self.radial_open {
            self.radial_open = false;
        } else {
            self.radial_open = true;
            self.radial_pos = Some(pos);
            self.haptic_requests.push(2);
        }
    }

    /// Drain pending native haptic feedback requests (`0` = tick, `1` = tap, `2` = confirm).
    pub fn take_haptics(&mut self) -> Vec<i32> {
        std::mem::take(&mut self.haptic_requests)
    }

    /// Cycle dock position (`Bottom -> Left -> Right -> Top -> Floating`) unless locked.
    pub fn cycle_dock_mode(&mut self) {
        if !self.locked {
            self.dock_mode = self.dock_mode.next();
            self.dirty = true;
            self.haptic_requests.push(0);
        }
    }

    /// Persist user layout preferences (`dock_mode`, `locked`, `collapsed`, `show_transport`, `origin`).
    pub fn save_prefs(&mut self, path: &Path) {
        let mut out = format!(
            "dock={}\nlocked={}\ncollapsed={}\ntransport={}\n",
            self.dock_mode.as_str(),
            self.locked,
            self.collapsed,
            self.show_transport,
        );
        if let Some(p) = self.origin {
            out.push_str(&format!("origin_x={:.1}\norigin_y={:.1}\n", p.x, p.y));
        }
        if std::fs::write(path, out).is_ok() {
            self.dirty = false;
        }
    }

    /// Load previously persisted layout preferences if present.
    pub fn load_prefs(&mut self, path: &Path) {
        let Ok(text) = std::fs::read_to_string(path) else {
            return;
        };
        let mut ox: Option<f32> = None;
        let mut oy: Option<f32> = None;
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            match k.trim() {
                "dock" => self.dock_mode = TouchDockMode::parse(v),
                "locked" => self.locked = v.trim() == "true",
                "collapsed" => self.collapsed = v.trim() == "true",
                "transport" => self.show_transport = v.trim() == "true",
                "origin_x" => ox = v.trim().parse().ok(),
                "origin_y" => oy = v.trim().parse().ok(),
                _ => {}
            }
        }
        if let (Some(x), Some(y)) = (ox, oy) {
            self.origin = Some(pos2(x, y));
        }
        self.dirty = false;
    }

    /// Clear all held/latched virtual modifiers.
    pub fn clear_all(&mut self) {
        self.shift = ModSlot::Off;
        self.alt = ModSlot::Off;
        self.ctrl = ModSlot::Off;
        self.space_held = false;
        self.shift_down_at = None;
        self.alt_down_at = None;
        self.ctrl_down_at = None;
    }

    pub fn active_modifiers(&self) -> Modifiers {
        if !self.is_shown() {
            return Modifiers::NONE;
        }
        Modifiers {
            alt: self.alt.active(),
            ctrl: self.ctrl.active(),
            shift: self.shift.active(),
            mac_cmd: self.ctrl.active(),
            command: self.ctrl.active(),
        }
    }

    pub fn apply_to_raw_input(&mut self, raw: &mut egui::RawInput) {
        let mods = self.active_modifiers();
        if !self.is_shown() {
            if self.was_virtual_mods != Modifiers::NONE {
                raw.events.push(Event::ModifiersChanged(Modifiers::NONE));
                self.was_virtual_mods = Modifiers::NONE;
            }
            self.drain_queued_actions(raw);
            return;
        }
        let mut saw_mod_event = false;
        if mods.any() {
            for ev in &mut raw.events {
                match ev {
                    Event::ModifiersChanged(m) => {
                        m.alt |= mods.alt;
                        m.ctrl |= mods.ctrl;
                        m.shift |= mods.shift;
                        m.mac_cmd |= mods.mac_cmd;
                        m.command |= mods.command;
                        saw_mod_event = true;
                    }
                    Event::PointerButton { modifiers, .. }
                    | Event::Key { modifiers, .. }
                    | Event::MouseWheel { modifiers, .. } => {
                        modifiers.alt |= mods.alt;
                        modifiers.ctrl |= mods.ctrl;
                        modifiers.shift |= mods.shift;
                        modifiers.mac_cmd |= mods.mac_cmd;
                        modifiers.command |= mods.command;
                    }
                    _ => {}
                }
            }
        }
        if !saw_mod_event && mods != self.was_virtual_mods {
            raw.events.push(Event::ModifiersChanged(mods));
        }
        self.was_virtual_mods = mods;
        if self.space_held {
            raw.events.push(Event::Key {
                key: Key::Space,
                physical_key: Some(Key::Space),
                pressed: true,
                repeat: true,
                modifiers: mods,
            });
        }
        self.drain_queued_actions(raw);
    }

    fn drain_queued_actions(&mut self, raw: &mut egui::RawInput) {
        let ctrl = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
        let ctrl_shift = Modifiers { ctrl: true, command: true, shift: true, ..Modifiers::NONE };
        let shift = Modifiers { shift: true, ..Modifiers::NONE };
        for action in self.queued_actions.drain(..) {
            let (key, modifiers) = match action {
                QueuedAction::Undo => (Key::Z, ctrl),
                QueuedAction::Redo => (Key::Z, ctrl_shift),
                QueuedAction::Escape => (Key::Escape, Modifiers::NONE),
                QueuedAction::SpaceToggle => (Key::Space, Modifiers::NONE),
                QueuedAction::StepBackFrame => (Key::PageUp, Modifiers::NONE),
                QueuedAction::StepForwardFrame => (Key::PageDown, Modifiers::NONE),
                QueuedAction::EasyEase => (Key::F9, Modifiers::NONE),
                QueuedAction::SplitLayer => (Key::D, ctrl_shift),
                QueuedAction::FitComp => (Key::Slash, shift),
                QueuedAction::DeleteSelection => (Key::Delete, Modifiers::NONE),
            };
            raw.events.push(Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers });
            raw.events.push(Event::Key { key, physical_key: Some(key), pressed: false, repeat: false, modifiers });
        }
    }

    pub fn update_slot(slot: &mut ModSlot, down_at: &mut Option<Instant>, pressed: bool, now: Instant) -> bool {
        let prev = *slot;
        if pressed {
            if down_at.is_none() {
                *down_at = Some(now);
                if *slot == ModSlot::Off {
                    *slot = ModSlot::Held;
                }
            }
        } else if let Some(started) = down_at.take() {
            let quick_tap = now.saturating_duration_since(started) <= LATCH_TAP_MAX;
            *slot = match (*slot, quick_tap) {
                (ModSlot::Latched, true) => ModSlot::Off,
                (ModSlot::Held, true) => ModSlot::Latched,
                (ModSlot::Held, false) => ModSlot::Off,
                (other, _) => other,
            };
        }
        *slot != prev && matches!(*slot, ModSlot::Latched | ModSlot::Off)
    }
}

/// Reserve and draw the modifier bar when docked to a screen edge (`Bottom`, `Left`, `Right`, `Top`).
pub fn show_docked(app: &mut EffectcraftApp, ui: &mut Ui, body: Rect) -> Rect {
    if !app.ui.touch_mods.is_shown() || app.ui.touch_mods.dock_mode == TouchDockMode::Floating {
        return body;
    }
    let t = app.tokens;
    let mode = app.ui.touch_mods.dock_mode;
    let collapsed = app.ui.touch_mods.collapsed;
    let expanded = app.ui.touch_mods.show_transport && !collapsed;
    let (bar_rect, remaining, border_line) = match mode {
        TouchDockMode::Bottom => {
            let h = if collapsed {
                DOCK_BAR_COLLAPSED
            } else if expanded {
                DOCK_BAR_THICKNESS_H_EXPANDED
            } else {
                DOCK_BAR_THICKNESS_H
            };
            let bar = Rect::from_min_max(pos2(body.min.x, (body.max.y - h).max(body.min.y)), body.max);
            let rem = Rect::from_min_max(body.min, pos2(body.max.x, (bar.min.y - 1.0).max(body.min.y)));
            (bar, rem, [pos2(bar.min.x, bar.min.y), pos2(bar.max.x, bar.min.y)])
        }
        TouchDockMode::Top => {
            let h = if collapsed {
                DOCK_BAR_COLLAPSED
            } else if expanded {
                DOCK_BAR_THICKNESS_H_EXPANDED
            } else {
                DOCK_BAR_THICKNESS_H
            };
            let bar = Rect::from_min_max(body.min, pos2(body.max.x, (body.min.y + h).min(body.max.y)));
            let rem = Rect::from_min_max(pos2(body.min.x, (bar.max.y + 1.0).min(body.max.y)), body.max);
            (bar, rem, [pos2(bar.min.x, bar.max.y), pos2(bar.max.x, bar.max.y)])
        }
        TouchDockMode::Left => {
            let w = if collapsed {
                DOCK_BAR_COLLAPSED
            } else if expanded {
                DOCK_BAR_THICKNESS_V_EXPANDED
            } else {
                DOCK_BAR_THICKNESS_V
            };
            let bar = Rect::from_min_max(body.min, pos2((body.min.x + w).min(body.max.x), body.max.y));
            let rem = Rect::from_min_max(pos2((bar.max.x + 1.0).min(body.max.x), body.min.y), body.max);
            (bar, rem, [pos2(bar.max.x, bar.min.y), pos2(bar.max.x, bar.max.y)])
        }
        TouchDockMode::Right => {
            let w = if collapsed {
                DOCK_BAR_COLLAPSED
            } else if expanded {
                DOCK_BAR_THICKNESS_V_EXPANDED
            } else {
                DOCK_BAR_THICKNESS_V
            };
            let bar = Rect::from_min_max(pos2((body.max.x - w).max(body.min.x), body.min.y), body.max);
            let rem = Rect::from_min_max(body.min, pos2((bar.min.x - 1.0).max(body.min.x), body.max.y));
            (bar, rem, [pos2(bar.min.x, bar.min.y), pos2(bar.min.x, bar.max.y)])
        }
        TouchDockMode::Floating => return body,
    };

    let p = ui.painter();
    p.rect_filled(bar_rect, 0.0, t.panel_bg);
    p.line_segment(border_line, Stroke::new(1.0, t.separator));

    let inner = bar_rect.shrink2(vec2(6.0, 4.0));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner).id_salt("effectcraft_touch_modifiers_docked"));
    let center = body.center();
    draw_controls(&mut app.ui.touch_mods, &mut child, &t, mode.is_vertical(), center);
    remaining
}

/// Draw the floating modifier bar (when in `Floating` mode) and the radial quick-menu (when open).
pub fn show_floating(app: &mut EffectcraftApp, ctx: &egui::Context) {
    let t = app.tokens;
    let screen = ctx.content_rect();
    let link_anim = ctx.animate_bool_with_time(egui::Id::unique("craft-link-popover-anim"), app.ui.touch_mods.link_menu_open, 0.16);
    if app.ui.touch_mods.link_menu_open || link_anim > 0.01 {
        show_craft_link_popover(&mut app.ui.touch_mods, ctx, screen, link_anim);
    }
    let radial_anim = ctx.animate_bool_with_time(egui::Id::unique("radial-menu-anim"), app.ui.touch_mods.radial_open, 0.16);
    if app.ui.touch_mods.radial_open || radial_anim > 0.01 {
        show_radial_menu(&mut app.ui.touch_mods, ctx, &t, screen, radial_anim);
    }
    if !app.ui.touch_mods.is_shown() || app.ui.touch_mods.dock_mode != TouchDockMode::Floating {
        return;
    }
    let default_pos = pos2(screen.min.x + 16.0, (screen.max.y - 76.0).max(screen.min.y + 48.0));
    let origin = app.ui.touch_mods.origin.unwrap_or(default_pos);
    let clamped = pos2(
        origin.x.clamp(screen.min.x + 6.0, (screen.max.x - 80.0).max(screen.min.x + 6.0)),
        origin.y.clamp(screen.min.y + 32.0, (screen.max.y - 46.0).max(screen.min.y + 32.0)),
    );
    app.ui.touch_mods.origin = Some(clamped);

    egui::Area::new(egui::Id::new("effectcraft_touch_modifiers"))
        .order(Order::Foreground)
        .fixed_pos(clamped)
        .interactable(true)
        .show(ctx, |ui| {
            let frame = egui::Frame::new()
                .fill(Color32::from_rgba_unmultiplied(t.panel_bg.r(), t.panel_bg.g(), t.panel_bg.b(), 238))
                .stroke(Stroke::new(1.0, t.field_border))
                .corner_radius(CornerRadius::same(10))
                .shadow(egui::Shadow {
                    offset: [0, 4],
                    blur: 14,
                    spread: 0,
                    color: Color32::from_black_alpha(96),
                })
                .inner_margin(egui::Margin::symmetric(8, 6));
            frame.show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = vec2(5.0, 0.0);
                    let grip_sense = if app.ui.touch_mods.locked { Sense::click() } else { Sense::click_and_drag() };
                    let (grip_rect, grip) = ui.allocate_exact_size(vec2(16.0, 32.0), grip_sense);
                    paint_grip(ui, grip_rect, if app.ui.touch_mods.locked { t.accent } else { t.text_dim });
                    if !app.ui.touch_mods.locked && grip.dragged() {
                        let d = grip.drag_delta();
                        let cur = app.ui.touch_mods.origin.unwrap_or(clamped);
                        app.ui.touch_mods.origin = Some(cur + d);
                        app.ui.touch_mods.dirty = true;
                    }
                    if grip.double_clicked() {
                        app.ui.touch_mods.collapsed = !app.ui.touch_mods.collapsed;
                        app.ui.touch_mods.dirty = true;
                    }
                    draw_controls(&mut app.ui.touch_mods, ui, &t, false, screen.center());
                });
            });
        });
}

fn show_radial_menu(state: &mut TouchModifiersState, ctx: &egui::Context, t: &Tokens, screen: Rect, anim: f32) {
    const ITEMS: [(&str, QueuedAction); 8] = [
        ("PLAY", QueuedAction::SpaceToggle),
        ("EASE", QueuedAction::EasyEase),
        ("SPLIT", QueuedAction::SplitLayer),
        ("DEL", QueuedAction::DeleteSelection),
        ("FIT", QueuedAction::FitComp),
        ("ESC", QueuedAction::Escape),
        ("UNDO", QueuedAction::Undo),
        ("REDO", QueuedAction::Redo),
    ];
    let scale = 0.95 + 0.05 * anim.clamp(0.0, 1.0);
    let outer_r = 104.0_f32 * scale;
    let inner_r = 28.0_f32 * scale;
    let raw_center = state.radial_pos.unwrap_or_else(|| screen.center());
    let center = pos2(
        raw_center.x.clamp(screen.min.x + outer_r + 12.0, (screen.max.x - outer_r - 12.0).max(screen.min.x + outer_r + 12.0)),
        raw_center.y.clamp(screen.min.y + outer_r + 12.0, (screen.max.y - outer_r - 12.0).max(screen.min.y + outer_r + 12.0)),
    );
    let area_rect = Rect::from_center_size(center, vec2(outer_r * 2.0 + 16.0, outer_r * 2.0 + 16.0));

    let mut close = false;
    let mut chosen: Option<QueuedAction> = None;

    egui::Area::new(egui::Id::new("effectcraft_radial_quick_menu"))
        .order(Order::Tooltip)
        .fixed_pos(area_rect.min)
        .interactable(true)
        .show(ctx, |ui| {
            let (rect, resp) = ui.allocate_exact_size(area_rect.size(), Sense::click());
            let c = rect.center();
            let p = ui.painter();

            p.circle_filled(c + vec2(0.0, 4.0), outer_r + 2.0, Color32::from_black_alpha(110));
            p.circle_filled(c, outer_r, Color32::from_rgba_unmultiplied(t.panel_bg.r(), t.panel_bg.g(), t.panel_bg.b(), (244.0 * anim.clamp(0.0, 1.0)) as u8));
            p.circle_stroke(c, outer_r, Stroke::new(1.2, t.field_border));

            let hover_idx = resp.hover_pos().and_then(|hp| {
                let d = hp - c;
                let dist = d.length();
                if dist < inner_r || dist > outer_r {
                    return None;
                }
                let mut ang = d.y.atan2(d.x) + std::f32::consts::FRAC_PI_2 + TAU / 16.0;
                if ang < 0.0 {
                    ang += TAU;
                }
                Some(((ang / TAU) * 8.0).floor() as usize % 8)
            });

            for (idx, (label, _)) in ITEMS.iter().enumerate() {
                let mid_ang = (idx as f32) * (TAU / 8.0) - std::f32::consts::FRAC_PI_2;
                let sep_ang = mid_ang - TAU / 16.0;
                p.line_segment(
                    [c + Vec2::angled(sep_ang) * inner_r, c + Vec2::angled(sep_ang) * outer_r],
                    Stroke::new(1.0, t.separator),
                );
                let pill_center = c + Vec2::angled(mid_ang) * ((inner_r + outer_r) * 0.54);
                let active = hover_idx == Some(idx);
                if active {
                    let pill = Rect::from_center_size(pill_center, vec2(54.0, 26.0));
                    p.rect_filled(pill, CornerRadius::same(6), t.accent);
                }
                let fg = if active { Color32::WHITE } else { t.text };
                p.text(pill_center, Align2::CENTER_CENTER, *label, Tokens::medium(10.5), fg);
            }

            p.circle_filled(c, inner_r, t.header_bg);
            p.circle_stroke(c, inner_r, Stroke::new(1.0, t.field_border));
            p.text(c, Align2::CENTER_CENTER, "×", Tokens::medium(14.0), t.text_dim);

            if resp.clicked() {
                if let Some(idx) = hover_idx {
                    chosen = Some(ITEMS[idx].1);
                }
                close = true;
            }
        });

    if ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !area_rect.contains(p))) {
        close = true;
    }
    if let Some(act) = chosen {
        state.queued_actions.push(act);
        state.haptic_requests.push(1);
    }
    if close {
        state.radial_open = false;
    }
}

fn draw_controls(state: &mut TouchModifiersState, ui: &mut Ui, t: &Tokens, vertical: bool, radial_default: Pos2) {
    let now = Instant::now();
    let key_w = if state.compact && !vertical { 40.0 } else { 48.0 };
    let key_h = if state.compact && !vertical { 30.0 } else { 32.0 };
    let key_size = vec2(key_w, key_h);
    let wide_size = if vertical { vec2(48.0, 32.0) } else { vec2(key_w + 8.0, key_h) };

    let draw_primary = |state: &mut TouchModifiersState, ui: &mut Ui| {
        if !state.collapsed {
            let shift_down = mod_button(ui, "SHIFT", state.shift, t, key_size);
            if TouchModifiersState::update_slot(&mut state.shift, &mut state.shift_down_at, shift_down, now) {
                state.haptic_requests.push(0);
            }

            let alt_down = mod_button(ui, "ALT", state.alt, t, key_size);
            if TouchModifiersState::update_slot(&mut state.alt, &mut state.alt_down_at, alt_down, now) {
                state.haptic_requests.push(0);
            }

            let ctrl_down = mod_button(ui, "CTRL", state.ctrl, t, key_size);
            if TouchModifiersState::update_slot(&mut state.ctrl, &mut state.ctrl_down_at, ctrl_down, now) {
                state.haptic_requests.push(0);
            }

            let (space_pressed, space_clicked) = hold_or_tap_button(ui, "SPACE", state.space_held, t, wide_size);
            state.space_held = space_pressed;
            if space_clicked {
                state.queued_actions.push(QueuedAction::SpaceToggle);
                state.haptic_requests.push(0);
            }

            if action_button(ui, "UNDO", t, key_size) {
                state.queued_actions.push(QueuedAction::Undo);
                state.haptic_requests.push(1);
            }
            if action_button(ui, "REDO", t, key_size) {
                state.queued_actions.push(QueuedAction::Redo);
                state.haptic_requests.push(1);
            }
            if action_button(ui, "ESC", t, if vertical { vec2(48.0, 30.0) } else { vec2(38.0, key_h) }) {
                state.queued_actions.push(QueuedAction::Escape);
                state.haptic_requests.push(0);
            }
            if toggle_button(ui, "EDIT", state.show_transport, t, if vertical { vec2(48.0, 28.0) } else { vec2(40.0, key_h) }) {
                state.show_transport = !state.show_transport;
                state.dirty = true;
                state.haptic_requests.push(0);
            }
        }

        let util_size = if vertical { vec2(48.0, 26.0) } else { vec2(30.0, key_h) };
        if dock_button(ui, state.dock_mode, state.locked, t, util_size) {
            state.cycle_dock_mode();
        }
        if lock_button(ui, state.locked, t, util_size) {
            state.locked = !state.locked;
            state.dirty = true;
            state.haptic_requests.push(1);
        }
        let collapse_label = if state.collapsed { "+" } else { "-" };
        if action_button(ui, collapse_label, t, if vertical { vec2(48.0, 24.0) } else { vec2(26.0, key_h) }) {
            state.collapsed = !state.collapsed;
            state.dirty = true;
            state.haptic_requests.push(0);
        }
    };

    let draw_transport = |state: &mut TouchModifiersState, ui: &mut Ui| {
        let t_size = if vertical { vec2(48.0, 30.0) } else { vec2(key_w, 30.0) };
        if action_button(ui, "-1F", t, t_size) {
            state.queued_actions.push(QueuedAction::StepBackFrame);
            state.haptic_requests.push(0);
        }
        if action_button(ui, "+1F", t, t_size) {
            state.queued_actions.push(QueuedAction::StepForwardFrame);
            state.haptic_requests.push(0);
        }
        if action_button(ui, "EASE", t, t_size) {
            state.queued_actions.push(QueuedAction::EasyEase);
            state.haptic_requests.push(1);
        }
        if action_button(ui, "SPLIT", t, t_size) {
            state.queued_actions.push(QueuedAction::SplitLayer);
            state.haptic_requests.push(1);
        }
        if action_button(ui, "FIT", t, t_size) {
            state.queued_actions.push(QueuedAction::FitComp);
            state.haptic_requests.push(0);
        }
        if action_button(ui, "DEL", t, t_size) {
            state.queued_actions.push(QueuedAction::DeleteSelection);
            state.haptic_requests.push(1);
        }
        if toggle_button(ui, "MENU", state.radial_open, t, t_size) {
            state.toggle_radial(radial_default);
        }
        if action_button(ui, "FONT", t, t_size) {
            state.font_folder_requested = true;
            state.haptic_requests.push(1);
        }
        if toggle_button(ui, "LINK", state.link_menu_open, t, t_size) {
            state.link_menu_open = !state.link_menu_open;
            state.haptic_requests.push(0);
        }
    };

    if vertical {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing = vec2(5.0, 0.0);
            ui.vertical_centered(|ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 5.0);
                draw_primary(state, ui);
            });
            if state.show_transport && !state.collapsed {
                ui.vertical_centered(|ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 5.0);
                    draw_transport(state, ui);
                });
            }
        });
    } else {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 4.0);
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing = vec2(5.0, 0.0);
                draw_primary(state, ui);
            });
            if state.show_transport && !state.collapsed {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing = vec2(5.0, 0.0);
                    draw_transport(state, ui);
                });
            }
        });
    }
}

fn paint_grip(ui: &Ui, rect: Rect, color: Color32) {
    let p = ui.painter();
    let cx = rect.center().x;
    for dy in [-6.0_f32, 0.0, 6.0] {
        p.circle_filled(pos2(cx - 2.5, rect.center().y + dy), 1.4, color);
        p.circle_filled(pos2(cx + 2.5, rect.center().y + dy), 1.4, color);
    }
}

fn mod_button(ui: &mut Ui, label: &str, slot: ModSlot, t: &Tokens, size: Vec2) -> bool {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let bg = match slot {
        ModSlot::Latched => t.accent,
        ModSlot::Held => t.accent_hover,
        ModSlot::Off if resp.hovered() => t.hover,
        ModSlot::Off => t.header_bg,
    };
    let fg = if slot.active() { Color32::WHITE } else { t.text };
    let border = if slot.active() { t.accent_hover } else { t.field_border };
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(6), bg);
    p.rect_stroke(rect, CornerRadius::same(6), Stroke::new(1.0, border), StrokeKind::Inside);
    p.text(rect.center(), Align2::CENTER_CENTER, label, Tokens::medium(10.5), fg);
    if slot == ModSlot::Latched {
        p.circle_filled(pos2(rect.max.x - 5.0, rect.min.y + 5.0), 2.2, Color32::WHITE);
    }
    resp.is_pointer_button_down_on()
}

fn hold_or_tap_button(ui: &mut Ui, label: &str, held: bool, t: &Tokens, size: Vec2) -> (bool, bool) {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let down = resp.is_pointer_button_down_on();
    let bg = if held || down {
        t.accent
    } else if resp.hovered() {
        t.hover
    } else {
        t.header_bg
    };
    let fg = if held || down { Color32::WHITE } else { t.text };
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(6), bg);
    p.rect_stroke(rect, CornerRadius::same(6), Stroke::new(1.0, t.field_border), StrokeKind::Inside);
    p.text(rect.center(), Align2::CENTER_CENTER, label, Tokens::medium(10.5), fg);
    (down, resp.clicked())
}

fn action_button(ui: &mut Ui, label: &str, t: &Tokens, size: Vec2) -> bool {
    let (alloc, resp) = ui.allocate_exact_size(size, Sense::click());
    let rect = if resp.is_pointer_button_down_on() { alloc.shrink(1.5) } else { alloc };
    let bg = if resp.is_pointer_button_down_on() {
        t.accent
    } else if resp.hovered() {
        t.hover
    } else {
        t.header_bg
    };
    let fg = if resp.is_pointer_button_down_on() { Color32::WHITE } else { t.text };
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(6), bg);
    p.rect_stroke(rect, CornerRadius::same(6), Stroke::new(1.0, Color32::from_white_alpha(20)), StrokeKind::Inside);
    p.text(rect.center(), Align2::CENTER_CENTER, label, Tokens::medium(10.5), fg);
    if label == "FONT" && shared_fonts_active(ui.ctx()) {
        p.circle_filled(pos2(rect.max.x - 5.0, rect.min.y + 5.0), 2.4, Color32::from_rgb(52, 211, 153));
    }
    resp.clicked()
}

fn toggle_button(ui: &mut Ui, label: &str, active: bool, t: &Tokens, size: Vec2) -> bool {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let bg = if active {
        t.accent
    } else if resp.hovered() {
        t.hover
    } else {
        t.header_bg
    };
    let fg = if active { Color32::WHITE } else { t.text_dim };
    let border = if active { t.accent_hover } else { t.field_border };
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(6), bg);
    p.rect_stroke(rect, CornerRadius::same(6), Stroke::new(1.0, border), StrokeKind::Inside);
    p.text(rect.center(), Align2::CENTER_CENTER, label, Tokens::medium(10.0), fg);
    resp.clicked()
}

fn dock_button(ui: &mut Ui, mode: TouchDockMode, locked: bool, t: &Tokens, size: Vec2) -> bool {
    let sense = if locked { Sense::hover() } else { Sense::click() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let bg = if !locked && resp.is_pointer_button_down_on() {
        t.accent
    } else if !locked && resp.hovered() {
        t.hover
    } else {
        t.header_bg
    };
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(6), bg);
    p.rect_stroke(rect, CornerRadius::same(6), Stroke::new(1.0, t.field_border), StrokeKind::Inside);

    let icon = Rect::from_center_size(rect.center(), vec2(14.0, 12.0));
    let fg = if locked { t.text_dim.gamma_multiply(0.55) } else { t.text };
    p.rect_stroke(icon, CornerRadius::same(2), Stroke::new(1.1, fg), StrokeKind::Inside);
    let bar = match mode {
        TouchDockMode::Bottom => Rect::from_min_max(pos2(icon.min.x + 1.5, icon.max.y - 4.0), pos2(icon.max.x - 1.5, icon.max.y - 1.5)),
        TouchDockMode::Top => Rect::from_min_max(pos2(icon.min.x + 1.5, icon.min.y + 1.5), pos2(icon.max.x - 1.5, icon.min.y + 4.0)),
        TouchDockMode::Left => Rect::from_min_max(pos2(icon.min.x + 1.5, icon.min.y + 1.5), pos2(icon.min.x + 4.5, icon.max.y - 1.5)),
        TouchDockMode::Right => Rect::from_min_max(pos2(icon.max.x - 4.5, icon.min.y + 1.5), pos2(icon.max.x - 1.5, icon.max.y - 1.5)),
        TouchDockMode::Floating => Rect::from_center_size(icon.center(), vec2(6.0, 4.0)),
    };
    p.rect_filled(bar, CornerRadius::same(1), if locked { fg } else { t.accent });
    let clicked = !locked && resp.clicked();
    let _ = resp.on_hover_text(if locked { "Unlock to change dock edge" } else { mode.tooltip() });
    clicked
}

fn lock_button(ui: &mut Ui, locked: bool, t: &Tokens, size: Vec2) -> bool {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let bg = if locked {
        t.accent
    } else if resp.hovered() {
        t.hover
    } else {
        t.header_bg
    };
    let fg = if locked { Color32::WHITE } else { t.text_dim };
    let border = if locked { t.accent_hover } else { t.field_border };
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(6), bg);
    p.rect_stroke(rect, CornerRadius::same(6), Stroke::new(1.0, border), StrokeKind::Inside);

    let c = rect.center();
    let body = Rect::from_center_size(pos2(c.x, c.y + 2.5), vec2(10.0, 7.5));
    p.rect_filled(body, CornerRadius::same(1), fg);
    let shackle_top = c.y - 5.0;
    let shackle_left = c.x - 3.0;
    let shackle_right = c.x + 3.0;
    let stroke = Stroke::new(1.4, fg);
    p.line_segment([pos2(shackle_left, body.min.y), pos2(shackle_left, shackle_top + 1.5)], stroke);
    p.line_segment([pos2(shackle_left, shackle_top + 1.5), pos2(shackle_right, shackle_top + 1.5)], stroke);
    if locked {
        p.line_segment([pos2(shackle_right, shackle_top + 1.5), pos2(shackle_right, body.min.y)], stroke);
    } else {
        p.line_segment([pos2(shackle_right, shackle_top + 1.5), pos2(shackle_right, shackle_top + 3.5)], stroke);
    }
    let clicked = resp.clicked();
    let _ = resp.on_hover_text(if locked { "Panel locked (tap to unlock)" } else { "Lock panel in place" });
    clicked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hold_sets_modifier_while_pressed_and_releases_on_up() {
        let mut slot = ModSlot::Off;
        let mut down_at = None;
        let t0 = Instant::now();
        TouchModifiersState::update_slot(&mut slot, &mut down_at, true, t0);
        assert_eq!(slot, ModSlot::Held);
        TouchModifiersState::update_slot(&mut slot, &mut down_at, false, t0 + Duration::from_millis(500));
        assert_eq!(slot, ModSlot::Off);
    }

    #[test]
    fn quick_tap_latches_until_tapped_again() {
        let mut slot = ModSlot::Off;
        let mut down_at = None;
        let t0 = Instant::now();
        TouchModifiersState::update_slot(&mut slot, &mut down_at, true, t0);
        TouchModifiersState::update_slot(&mut slot, &mut down_at, false, t0 + Duration::from_millis(80));
        assert_eq!(slot, ModSlot::Latched);

        let t1 = t0 + Duration::from_millis(400);
        TouchModifiersState::update_slot(&mut slot, &mut down_at, true, t1);
        TouchModifiersState::update_slot(&mut slot, &mut down_at, false, t1 + Duration::from_millis(60));
        assert_eq!(slot, ModSlot::Off);
    }

    #[test]
    fn queued_undo_and_redo_emit_matching_key_events() {
        let mut state = TouchModifiersState { visible: true, ..Default::default() };
        state.queued_actions.push(QueuedAction::Undo);
        state.queued_actions.push(QueuedAction::Redo);
        let mut raw = egui::RawInput::default();
        state.apply_to_raw_input(&mut raw);
        let pressed_keys: Vec<(Key, bool, bool)> = raw
            .events
            .iter()
            .filter_map(|e| match e {
                Event::Key { key, pressed: true, modifiers, .. } => Some((*key, modifiers.ctrl, modifiers.shift)),
                _ => None,
            })
            .collect();
        assert_eq!(pressed_keys, vec![(Key::Z, true, false), (Key::Z, true, true)]);
    }

    #[test]
    fn hardware_keyboard_hides_bar_and_clears_latched_modifiers() {
        let mut state = TouchModifiersState { visible: true, shift: ModSlot::Latched, ctrl: ModSlot::Held, ..Default::default() };
        assert!(state.is_shown());
        state.set_hardware_keyboard(true);
        assert!(!state.is_shown());
        assert_eq!(state.shift, ModSlot::Off);
        assert_eq!(state.ctrl, ModSlot::Off);
        assert_eq!(state.active_modifiers(), Modifiers::NONE);

        state.set_hardware_keyboard(false);
        assert!(state.is_shown());
    }

    #[test]
    fn dock_mode_cycles_when_unlocked_and_stays_fixed_when_locked() {
        let mut state = TouchModifiersState::default();
        assert_eq!(state.dock_mode, TouchDockMode::Bottom);
        state.cycle_dock_mode();
        assert_eq!(state.dock_mode, TouchDockMode::Left);
        state.locked = true;
        state.cycle_dock_mode();
        assert_eq!(state.dock_mode, TouchDockMode::Left);
    }

    #[test]
    fn prefs_round_trip_persists_dock_lock_and_transport() {
        let path = std::env::temp_dir().join("effectcraft_touch_mods_test.cfg");
        let mut s1 = TouchModifiersState {
            dock_mode: TouchDockMode::Left,
            locked: true,
            collapsed: false,
            show_transport: true,
            origin: Some(pos2(88.0, 210.5)),
            ..Default::default()
        };
        s1.save_prefs(&path);
        let mut s2 = TouchModifiersState::default();
        s2.load_prefs(&path);
        let _ = std::fs::remove_file(&path);
        assert_eq!(s2.dock_mode, TouchDockMode::Left);
        assert!(s2.locked);
        assert!(s2.show_transport);
        assert_eq!(s2.origin, Some(pos2(88.0, 210.5)));
    }
}

fn shared_fonts_active(ctx: &egui::Context) -> bool {
    let key = egui::Id::unique("craft_shared_fonts_active");
    let time = ctx.input(|i| i.time);
    let cached: Option<(f64, bool)> = ctx.data(|d| d.get_temp(key));
    if let Some((at, active)) = cached
        && (time - at).abs() < 2.0
    {
        return active;
    }
    let active = std::env::var_os("HOME")
        .map(|h| std::path::PathBuf::from(h).join(".local/share/fonts"))
        .and_then(|dir| std::fs::read_dir(dir).ok())
        .is_some_and(|mut it| it.next().is_some());
    ctx.data_mut(|d| d.insert_temp(key, (time, active)));
    active
}

fn show_craft_link_popover(state: &mut TouchModifiersState, ctx: &egui::Context, screen: Rect, anim: f32) {
    let a = anim.clamp(0.0, 1.0);
    let scale = 0.95 + 0.05 * a;
    let w = 232.0 * scale;
    let h = 238.0 * scale;
    let rect = Rect::from_center_size(screen.center(), vec2(w, h));
    let mut picked: Option<i32> = None;
    let mut close = false;

    egui::Area::new(egui::Id::unique("effectcraft_craft_link_popover"))
        .order(Order::Tooltip)
        .fixed_pos(rect.min)
        .interactable(true)
        .show(ctx, |ui| {
            let frame = egui::Frame::new()
                .fill(Color32::from_rgba_unmultiplied(17, 20, 28, (246.0 * a) as u8))
                .stroke(Stroke::new(1.0, Color32::from_white_alpha((24.0 * a) as u8)))
                .corner_radius(CornerRadius::same(12))
                .shadow(egui::Shadow { offset: [0, 8], blur: 22, spread: 0, color: Color32::from_black_alpha((120.0 * a) as u8) })
                .inner_margin(egui::Margin::same(12));
            frame.show(ui, |ui| {
                ui.set_min_width(w - 24.0);
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("CRAFT LINK").size(10.0).color(Color32::from_rgb(96, 165, 250)));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if link_menu_btn(ui, "×", vec2(24.0, 20.0), false) {
                            close = true;
                        }
                    });
                });
                ui.add_space(6.0);
                for (label, code, accent) in [
                    ("Sincronizar Agora (Round-Trip)", 1, true),
                    ("Verificar Atualizações de Link", 2, false),
                    ("Abrir Craft Link Hub", 3, false),
                    ("Enviar → EffectCraft", 4, false),
                    ("Enviar → FilmCraft", 5, false),
                    ("Enviar → VectorCraft", 6, false),
                    ("Enviar → PhotoCraft", 7, false),
                ] {
                    if code == 4 && "effectcraft" == "effectcraft" { continue; }
                    if code == 5 && "effectcraft" == "filmcraft" { continue; }
                    if code == 6 && "effectcraft" == "vectorcraft" { continue; }
                    if code == 7 && "effectcraft" == "photocraft" { continue; }
                    if link_menu_btn(ui, label, vec2(w - 24.0, 26.0), accent) {
                        picked = Some(code);
                        close = true;
                    }
                    ui.add_space(3.0);
                }
            });
        });

    if ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !rect.contains(p))) {
        close = true;
    }
    if let Some(code) = picked {
        state.link_action_requested = Some(code);
        state.haptic_requests.push(1);
    }
    if close {
        state.link_menu_open = false;
    }
}

fn link_menu_btn(ui: &mut Ui, label: &str, size: Vec2, accent: bool) -> bool {
    let (alloc, resp) = ui.allocate_exact_size(size, Sense::click());
    let rect = if resp.is_pointer_button_down_on() { alloc.shrink(1.0) } else { alloc };
    let bg = if accent {
        Color32::from_rgb(37, 99, 235)
    } else if resp.hovered() {
        Color32::from_rgba_unmultiplied(45, 53, 72, 240)
    } else {
        Color32::from_rgba_unmultiplied(28, 33, 46, 225)
    };
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(6), bg);
    p.rect_stroke(rect, CornerRadius::same(6), Stroke::new(1.0, Color32::from_white_alpha(18)), StrokeKind::Inside);
    p.text(rect.center(), Align2::CENTER_CENTER, label, egui::FontId::proportional(10.5), Color32::WHITE);
    resp.clicked()
}
