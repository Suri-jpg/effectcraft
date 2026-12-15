//! Dockable, lockable on-screen touch modifier bar for tablet editing (Shift, Alt, Ctrl, Space,
//! Undo, Redo, Esc).
//!
//! Designed for tablets without a physical keyboard:
//! - Automatically hides and clears virtual modifiers as soon as an external hardware keyboard is
//!   detected, releasing 100% of the viewport back to the workspace.
//! - Can be docked as a native application panel on any screen edge (`Bottom`, `Left`, `Right`,
//!   `Top`) or floated freely (`Floating`), and **locked** in place so it behaves like a permanent
//!   panel of the app without accidental drags or undocking.

use std::time::{Duration, Instant};

use egui::{Align2, Color32, CornerRadius, Event, Key, Modifiers, Order, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};

use crate::EffectcraftApp;
use crate::theme::Tokens;

const LATCH_TAP_MAX: Duration = Duration::from_millis(260);
const DOCK_BAR_THICKNESS_H: f32 = 42.0;
const DOCK_BAR_THICKNESS_V: f32 = 62.0;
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
}

#[derive(Clone, Debug)]
pub struct TouchModifiersState {
    pub visible: bool,
    pub dock_mode: TouchDockMode,
    pub locked: bool,
    pub hardware_keyboard_connected: bool,
    pub shift: ModSlot,
    pub alt: ModSlot,
    pub ctrl: ModSlot,
    pub space_held: bool,
    pub queued_actions: Vec<QueuedAction>,
    pub origin: Option<Pos2>,
    pub collapsed: bool,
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
            shift: ModSlot::Off,
            alt: ModSlot::Off,
            ctrl: ModSlot::Off,
            space_held: false,
            queued_actions: Vec::new(),
            origin: None,
            collapsed: false,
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

    /// Cycle dock position (`Bottom -> Left -> Right -> Top -> Floating`) unless locked.
    pub fn cycle_dock_mode(&mut self) {
        if !self.locked {
            self.dock_mode = self.dock_mode.next();
        }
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
            self.queued_actions.clear();
            if self.was_virtual_mods != Modifiers::NONE {
                raw.events.push(Event::ModifiersChanged(Modifiers::NONE));
                self.was_virtual_mods = Modifiers::NONE;
            }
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
        for action in self.queued_actions.drain(..) {
            match action {
                QueuedAction::Undo => {
                    let m = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
                    raw.events.push(Event::Key { key: Key::Z, physical_key: Some(Key::Z), pressed: true, repeat: false, modifiers: m });
                    raw.events.push(Event::Key { key: Key::Z, physical_key: Some(Key::Z), pressed: false, repeat: false, modifiers: m });
                }
                QueuedAction::Redo => {
                    let m = Modifiers { ctrl: true, command: true, shift: true, ..Modifiers::NONE };
                    raw.events.push(Event::Key { key: Key::Z, physical_key: Some(Key::Z), pressed: true, repeat: false, modifiers: m });
                    raw.events.push(Event::Key { key: Key::Z, physical_key: Some(Key::Z), pressed: false, repeat: false, modifiers: m });
                }
                QueuedAction::Escape => {
                    raw.events.push(Event::Key {
                        key: Key::Escape,
                        physical_key: Some(Key::Escape),
                        pressed: true,
                        repeat: false,
                        modifiers: Modifiers::NONE,
                    });
                    raw.events.push(Event::Key {
                        key: Key::Escape,
                        physical_key: Some(Key::Escape),
                        pressed: false,
                        repeat: false,
                        modifiers: Modifiers::NONE,
                    });
                }
                QueuedAction::SpaceToggle => {
                    raw.events.push(Event::Key {
                        key: Key::Space,
                        physical_key: Some(Key::Space),
                        pressed: true,
                        repeat: false,
                        modifiers: Modifiers::NONE,
                    });
                    raw.events.push(Event::Key {
                        key: Key::Space,
                        physical_key: Some(Key::Space),
                        pressed: false,
                        repeat: false,
                        modifiers: Modifiers::NONE,
                    });
                }
            }
        }
    }

    pub fn update_slot(slot: &mut ModSlot, down_at: &mut Option<Instant>, pressed: bool, now: Instant) {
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
    }
}

/// Reserve and draw the modifier bar when docked to a screen edge (`Bottom`, `Left`, `Right`, `Top`).
/// Returns the remaining `body` rect for the main dock area. When hidden (including when an external
/// keyboard is connected) or in `Floating` mode, returns `body` untouched.
pub fn show_docked(app: &mut EffectcraftApp, ui: &mut Ui, body: Rect) -> Rect {
    if !app.ui.touch_mods.is_shown() || app.ui.touch_mods.dock_mode == TouchDockMode::Floating {
        return body;
    }
    let t = app.tokens;
    let mode = app.ui.touch_mods.dock_mode;
    let collapsed = app.ui.touch_mods.collapsed;
    let (bar_rect, remaining, border_line) = match mode {
        TouchDockMode::Bottom => {
            let h = if collapsed { DOCK_BAR_COLLAPSED } else { DOCK_BAR_THICKNESS_H };
            let bar = Rect::from_min_max(pos2(body.min.x, (body.max.y - h).max(body.min.y)), body.max);
            let rem = Rect::from_min_max(body.min, pos2(body.max.x, (bar.min.y - 1.0).max(body.min.y)));
            (bar, rem, [pos2(bar.min.x, bar.min.y), pos2(bar.max.x, bar.min.y)])
        }
        TouchDockMode::Top => {
            let h = if collapsed { DOCK_BAR_COLLAPSED } else { DOCK_BAR_THICKNESS_H };
            let bar = Rect::from_min_max(body.min, pos2(body.max.x, (body.min.y + h).min(body.max.y)));
            let rem = Rect::from_min_max(pos2(body.min.x, (bar.max.y + 1.0).min(body.max.y)), body.max);
            (bar, rem, [pos2(bar.min.x, bar.max.y), pos2(bar.max.x, bar.max.y)])
        }
        TouchDockMode::Left => {
            let w = if collapsed { DOCK_BAR_COLLAPSED } else { DOCK_BAR_THICKNESS_V };
            let bar = Rect::from_min_max(body.min, pos2((body.min.x + w).min(body.max.x), body.max.y));
            let rem = Rect::from_min_max(pos2((bar.max.x + 1.0).min(body.max.x), body.min.y), body.max);
            (bar, rem, [pos2(bar.max.x, bar.min.y), pos2(bar.max.x, bar.max.y)])
        }
        TouchDockMode::Right => {
            let w = if collapsed { DOCK_BAR_COLLAPSED } else { DOCK_BAR_THICKNESS_V };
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
    draw_controls(&mut app.ui.touch_mods, &mut child, &t, mode.is_vertical());
    remaining
}

/// Draw the floating modifier bar when in `Floating` mode.
pub fn show_floating(app: &mut EffectcraftApp, ctx: &egui::Context) {
    if !app.ui.touch_mods.is_shown() || app.ui.touch_mods.dock_mode != TouchDockMode::Floating {
        return;
    }
    let t = app.tokens;
    let screen = ctx.content_rect();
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
                    }
                    if grip.double_clicked() {
                        app.ui.touch_mods.collapsed = !app.ui.touch_mods.collapsed;
                    }
                    draw_controls(&mut app.ui.touch_mods, ui, &t, false);
                });
            });
        });
}

fn draw_controls(state: &mut TouchModifiersState, ui: &mut Ui, t: &Tokens, vertical: bool) {
    let now = Instant::now();
    let mut render_items = |ui: &mut Ui| {
        if !state.collapsed {
            let key_size = vec2(48.0, 32.0);
            let wide_size = if vertical { vec2(48.0, 32.0) } else { vec2(56.0, 32.0) };

            let shift_down = mod_button(ui, "SHIFT", state.shift, t, key_size);
            TouchModifiersState::update_slot(&mut state.shift, &mut state.shift_down_at, shift_down, now);

            let alt_down = mod_button(ui, "ALT", state.alt, t, key_size);
            TouchModifiersState::update_slot(&mut state.alt, &mut state.alt_down_at, alt_down, now);

            let ctrl_down = mod_button(ui, "CTRL", state.ctrl, t, key_size);
            TouchModifiersState::update_slot(&mut state.ctrl, &mut state.ctrl_down_at, ctrl_down, now);

            let (space_pressed, space_clicked) = hold_or_tap_button(ui, "SPACE", state.space_held, t, wide_size);
            state.space_held = space_pressed;
            if space_clicked {
                state.queued_actions.push(QueuedAction::SpaceToggle);
            }

            if action_button(ui, "UNDO", t, key_size) {
                state.queued_actions.push(QueuedAction::Undo);
            }
            if action_button(ui, "REDO", t, key_size) {
                state.queued_actions.push(QueuedAction::Redo);
            }
            if action_button(ui, "ESC", t, if vertical { vec2(48.0, 30.0) } else { vec2(42.0, 32.0) }) {
                state.queued_actions.push(QueuedAction::Escape);
            }
        }

        let util_size = if vertical { vec2(48.0, 26.0) } else { vec2(30.0, 32.0) };
        if dock_button(ui, state.dock_mode, state.locked, t, util_size) {
            state.cycle_dock_mode();
        }
        if lock_button(ui, state.locked, t, util_size) {
            state.locked = !state.locked;
        }
        let collapse_label = if state.collapsed { "+" } else { "-" };
        if action_button(ui, collapse_label, t, if vertical { vec2(48.0, 24.0) } else { vec2(26.0, 32.0) }) {
            state.collapsed = !state.collapsed;
        }
    };

    if vertical {
        ui.vertical_centered(|ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 5.0);
            render_items(ui);
        });
    } else {
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing = vec2(5.0, 0.0);
            render_items(ui);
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
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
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
    p.rect_stroke(rect, CornerRadius::same(6), Stroke::new(1.0, t.field_border), StrokeKind::Inside);
    p.text(rect.center(), Align2::CENTER_CENTER, label, Tokens::medium(10.5), fg);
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
}
