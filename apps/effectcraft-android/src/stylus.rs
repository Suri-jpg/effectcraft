//! Android tablet stylus (S Pen / USI / MPP) and multi-touch pointer translator.
//!
//! Converts Android `MotionEvent` samples into `egui::Event`s with palm rejection,
//! 45 ms tap/pinch disambiguation, barrel/long-press secondary click, and two-finger pan/zoom.

use std::time::{Duration, Instant};

use egui::{Event, Key, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, Pos2, TouchDeviceId, TouchId, TouchPhase};

pub const PEN_DEVICE: TouchDeviceId = TouchDeviceId(1);
pub const FINGER_DEVICE: TouchDeviceId = TouchDeviceId(2);

pub const TOOL_TYPE_FINGER: i32 = 1;
pub const TOOL_TYPE_STYLUS: i32 = 2;
pub const TOOL_TYPE_MOUSE: i32 = 3;
pub const TOOL_TYPE_ERASER: i32 = 4;

pub const ACTION_DOWN: i32 = 0;
pub const ACTION_UP: i32 = 1;
pub const ACTION_MOVE: i32 = 2;
pub const ACTION_CANCEL: i32 = 3;
pub const ACTION_POINTER_DOWN: i32 = 5;
pub const ACTION_POINTER_UP: i32 = 6;
pub const ACTION_HOVER_MOVE: i32 = 7;
pub const ACTION_HOVER_ENTER: i32 = 9;
pub const ACTION_HOVER_EXIT: i32 = 10;
pub const ACTION_BUTTON_PRESS: i32 = 11;
pub const ACTION_BUTTON_RELEASE: i32 = 12;

pub const BUTTON_SECONDARY: i32 = 1 << 1;
pub const BUTTON_TERTIARY: i32 = 1 << 2;
pub const BUTTON_STYLUS_PRIMARY: i32 = 1 << 5;

pub const SAMPLE_STRIDE: usize = 5;
const TAP_DISAMBIGUATION: Duration = Duration::from_millis(45);
const LONG_PRESS_DELAY: Duration = Duration::from_millis(450);
const MULTI_TAP_MAX_DURATION: Duration = Duration::from_millis(260);
const MULTI_TAP_MAX_DRIFT_PT: f32 = 10.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MotionSample {
    pub x_px: f32,
    pub y_px: f32,
    pub pressure: f32,
    pub tilt_rad: f32,
    pub orientation_rad: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MotionBatch {
    pub action: i32,
    pub pointer_id: i32,
    pub tool_type: i32,
    pub buttons: i32,
    pub samples: Vec<MotionSample>,
}

pub fn unpack_samples(raw: &[f32]) -> Vec<MotionSample> {
    let mut out = Vec::with_capacity(raw.len() / SAMPLE_STRIDE);
    let mut i = 0;
    while i + SAMPLE_STRIDE <= raw.len() {
        out.push(MotionSample {
            x_px: raw[i],
            y_px: raw[i + 1],
            pressure: raw[i + 2],
            tilt_rad: raw[i + 3],
            orientation_rad: raw[i + 4],
        });
        i += SAMPLE_STRIDE;
    }
    out
}

#[derive(Default)]
pub struct AndroidPointers {
    queued: Vec<MotionBatch>,
    pen: Option<i32>,
    fingers: Vec<(i32, Pos2)>,
    two_finger_active: bool,
    prev_mid: Option<Pos2>,
    prev_dist: Option<f32>,
    pending_primary: Option<(i32, Pos2, Instant)>,
    deferred_release: Option<(Pos2, PointerButton)>,
    finger_down: Option<(i32, Pos2, Instant)>,
    long_press_fired: bool,
    primary: Option<i32>,
    button: Option<PointerButton>,
    multi_tap_start: Option<Instant>,
    multi_tap_max_fingers: usize,
    multi_tap_origins: Vec<(i32, Pos2)>,
    multi_tap_invalidated: bool,
    radial_trigger: Option<Pos2>,
    haptics: Vec<i32>,
    pressed_this_drain: bool,
    prev_hover_btn: bool,
}

impl AndroidPointers {
    pub fn push_batch(&mut self, batch: MotionBatch) {
        self.queued.push(batch);
    }

    pub fn has_pending_timer(&self) -> bool {
        self.deferred_release.is_some()
            || self.pending_primary.is_some()
            || (self.finger_down.is_some() && !self.long_press_fired)
    }

    pub fn take_radial_trigger(&mut self) -> Option<Pos2> {
        self.radial_trigger.take()
    }

    pub fn take_haptics(&mut self) -> Vec<i32> {
        std::mem::take(&mut self.haptics)
    }

    pub fn drain_events(&mut self, pixels_per_point: f32) -> Vec<Event> {
        let scale = if pixels_per_point.is_finite() && pixels_per_point > 0.0 { pixels_per_point } else { 1.0 };
        let mut out = Vec::new();
        self.pressed_this_drain = false;
        if let Some((pos, button)) = self.deferred_release.take() {
            out.push(Event::PointerButton { pos, button, pressed: false, modifiers: Modifiers::NONE });
        }
        let batches = std::mem::take(&mut self.queued);
        for batch in batches {
            self.process_batch(&batch, scale, &mut out);
        }
        self.check_tap_commit(&mut out);
        self.check_long_press(&mut out);
        out
    }

    fn check_tap_commit(&mut self, out: &mut Vec<Event>) {
        let Some((id, start_pos, t0)) = self.pending_primary else {
            return;
        };
        if self.two_finger_active || self.long_press_fired || self.fingers.len() != 1 {
            return;
        }
        if t0.elapsed() >= TAP_DISAMBIGUATION {
            self.pending_primary = None;
            self.emit_press(id, start_pos, PointerButton::Primary, out);
        }
    }

    fn check_long_press(&mut self, out: &mut Vec<Event>) {
        let Some((id, start_pos, t0)) = self.finger_down else {
            return;
        };
        if self.long_press_fired || self.two_finger_active || self.fingers.len() != 1 {
            return;
        }
        if t0.elapsed() < LONG_PRESS_DELAY {
            return;
        }
        self.long_press_fired = true;
        self.finger_down = None;
        self.pending_primary = None;
        if self.primary == Some(id) {
            self.emit_release(start_pos, out);
        }
        out.push(touch_ev(FINGER_DEVICE, id, TouchPhase::Cancel, start_pos, None));
        out.push(Event::PointerMoved(start_pos));
        out.push(Event::PointerButton {
            pos: start_pos,
            button: PointerButton::Secondary,
            pressed: true,
            modifiers: Modifiers::NONE,
        });
        self.deferred_release = Some((start_pos, PointerButton::Secondary));
    }

    fn process_batch(&mut self, batch: &MotionBatch, scale: f32, out: &mut Vec<Event>) {
        let Some(&last) = batch.samples.last() else {
            return;
        };
        let pos = Pos2::new(last.x_px / scale, last.y_px / scale);
        match batch.tool_type {
            TOOL_TYPE_STYLUS | TOOL_TYPE_ERASER => self.handle_stylus(batch, last, pos, scale, out),
            TOOL_TYPE_MOUSE => self.handle_mouse(batch, pos, out),
            _ => self.handle_finger(batch, last, pos, scale, out),
        }
    }

    fn handle_stylus(&mut self, batch: &MotionBatch, last: MotionSample, pos: Pos2, scale: f32, out: &mut Vec<Event>) {
        let id = batch.pointer_id;
        let side_btn = (batch.buttons & BUTTON_STYLUS_PRIMARY) != 0;
        let button = if side_btn { PointerButton::Secondary } else { PointerButton::Primary };
        let force = Some(last.pressure.clamp(0.0, 1.0));

        match batch.action {
            ACTION_DOWN | ACTION_POINTER_DOWN => {
                if let Some((def_pos, def_btn)) = self.deferred_release.take() {
                    out.push(Event::PointerButton { pos: def_pos, button: def_btn, pressed: false, modifiers: Modifiers::NONE });
                }
                self.cancel_fingers(pos, out);
                self.pen = Some(id);
                self.prev_hover_btn = side_btn;
                out.push(touch_ev(PEN_DEVICE, id, TouchPhase::Start, pos, force));
                self.emit_press(id, pos, button, out);
                self.pressed_this_drain = true;
            }
            ACTION_MOVE if self.pen == Some(id) => {
                for s in batch.samples.iter().take(batch.samples.len().saturating_sub(1)) {
                    let pt = Pos2::new(s.x_px / scale, s.y_px / scale);
                    out.push(touch_ev(PEN_DEVICE, id, TouchPhase::Move, pt, Some(s.pressure.clamp(0.0, 1.0))));
                    out.push(Event::PointerMoved(pt));
                }
                out.push(touch_ev(PEN_DEVICE, id, TouchPhase::Move, pos, force));
                out.push(Event::PointerMoved(pos));
            }
            ACTION_BUTTON_PRESS => {
                if self.pen.is_none() && side_btn {
                    self.radial_trigger = Some(pos);
                    self.haptics.push(2);
                }
                self.prev_hover_btn = side_btn;
            }
            ACTION_BUTTON_RELEASE => {
                self.prev_hover_btn = false;
            }
            ACTION_HOVER_ENTER | ACTION_HOVER_MOVE => {
                if side_btn && !self.prev_hover_btn && self.pen.is_none() {
                    self.radial_trigger = Some(pos);
                    self.haptics.push(2);
                }
                self.prev_hover_btn = side_btn;
                if self.primary.is_none() {
                    out.push(Event::PointerMoved(pos));
                }
            }
            ACTION_HOVER_EXIT => {
                self.prev_hover_btn = false;
                if self.primary.is_none() {
                    out.push(Event::PointerGone);
                }
            }
            ACTION_UP | ACTION_POINTER_UP | ACTION_CANCEL if self.pen == Some(id) => {
                let phase = if batch.action == ACTION_CANCEL { TouchPhase::Cancel } else { TouchPhase::End };
                self.pen = None;
                out.push(touch_ev(PEN_DEVICE, id, phase, pos, force));
                if self.primary == Some(id) {
                    if batch.action != ACTION_CANCEL && self.pressed_this_drain {
                        let btn = self.button.take().unwrap_or(PointerButton::Primary);
                        self.primary = None;
                        self.deferred_release = Some((pos, btn));
                    } else {
                        self.emit_release(pos, out);
                    }
                }
            }
            _ => {}
        }
    }

    fn handle_finger(&mut self, batch: &MotionBatch, last: MotionSample, pos: Pos2, scale: f32, out: &mut Vec<Event>) {
        if self.pen.is_some() {
            return;
        }
        let id = batch.pointer_id;
        let force = Some(last.pressure.clamp(0.0, 1.0));
        match batch.action {
            ACTION_DOWN | ACTION_POINTER_DOWN => self.on_finger_down(id, pos, force, out),
            ACTION_MOVE => self.on_finger_move(batch, id, pos, force, scale, out),
            ACTION_UP | ACTION_POINTER_UP | ACTION_CANCEL => self.on_finger_up(batch.action, id, pos, force, out),
            _ => {}
        }
    }

    fn on_finger_down(&mut self, id: i32, pos: Pos2, force: Option<f32>, out: &mut Vec<Event>) {
        self.upsert_finger(id, pos);
        out.push(touch_ev(FINGER_DEVICE, id, TouchPhase::Start, pos, force));
        if self.fingers.len() >= 2 {
            self.pending_primary = None;
            self.finger_down = None;
            self.long_press_fired = false;
            let (mid, dist) = two_finger_metrics(&self.fingers);
            if self.primary.is_some() {
                self.emit_release(pos, out);
            }
            out.push(Event::PointerMoved(mid));
            self.two_finger_active = true;
            if self.multi_tap_start.is_none() {
                self.multi_tap_start = Some(Instant::now());
                self.multi_tap_invalidated = false;
                self.multi_tap_origins = self.fingers.clone();
            } else if !self.multi_tap_invalidated
                && !self.multi_tap_origins.iter().any(|(f, _)| *f == id)
            {
                self.multi_tap_origins.push((id, pos));
            }
            self.multi_tap_max_fingers = self.multi_tap_max_fingers.max(self.fingers.len());
            self.prev_mid = Some(mid);
            self.prev_dist = Some(dist);
        } else if !self.two_finger_active && self.primary.is_none() {
            let now = Instant::now();
            self.pending_primary = Some((id, pos, now));
            self.finger_down = Some((id, pos, now));
            self.long_press_fired = false;
            out.push(Event::PointerMoved(pos));
        }
    }

    fn on_finger_move(
        &mut self,
        batch: &MotionBatch,
        id: i32,
        pos: Pos2,
        force: Option<f32>,
        scale: f32,
        out: &mut Vec<Event>,
    ) {
        if !self.upsert_existing_finger(id, pos) {
            return;
        }
        if self.two_finger_active {
            if !self.multi_tap_invalidated
                && self.multi_tap_origins.iter().any(|(f, start)| *f == id && pos.distance(*start) > MULTI_TAP_MAX_DRIFT_PT)
            {
                self.multi_tap_invalidated = true;
            }
            out.push(touch_ev(FINGER_DEVICE, id, TouchPhase::Move, pos, force));
            self.emit_two_finger_wheel_and_zoom(out);
            return;
        }
        if self.long_press_fired {
            return;
        }
        if let Some((pid, start_pos, _)) = self.pending_primary
            && pid == id
            && pos.distance(start_pos) > 8.0
        {
            self.pending_primary = None;
            self.finger_down = None;
            self.emit_press(id, start_pos, PointerButton::Primary, out);
        }
        if let Some((fid, start_pos, _)) = self.finger_down
            && fid == id
            && pos.distance(start_pos) > 10.0
        {
            self.finger_down = None;
        }
        for s in batch.samples.iter().take(batch.samples.len().saturating_sub(1)) {
            let pt = Pos2::new(s.x_px / scale, s.y_px / scale);
            out.push(touch_ev(FINGER_DEVICE, id, TouchPhase::Move, pt, Some(s.pressure.clamp(0.0, 1.0))));
            if self.primary == Some(id) {
                out.push(Event::PointerMoved(pt));
            }
        }
        out.push(touch_ev(FINGER_DEVICE, id, TouchPhase::Move, pos, force));
        if self.primary == Some(id) {
            out.push(Event::PointerMoved(pos));
        }
    }

    fn on_finger_up(&mut self, action: i32, id: i32, pos: Pos2, force: Option<f32>, out: &mut Vec<Event>) {
        let phase = if action == ACTION_CANCEL { TouchPhase::Cancel } else { TouchPhase::End };
        let was_long_press = self.long_press_fired;
        if let Some(idx) = self.fingers.iter().position(|(f, _)| *f == id) {
            self.fingers.remove(idx);
            if !was_long_press {
                out.push(touch_ev(FINGER_DEVICE, id, phase, pos, force));
            }
        }
        if !was_long_press && let Some((pid, start_pos, _)) = self.pending_primary.filter(|(p, _, _)| *p == id) {
            self.pending_primary = None;
            if action != ACTION_CANCEL {
                self.emit_press(pid, start_pos, PointerButton::Primary, out);
                self.primary = None;
                self.button = None;
                self.deferred_release = Some((pos, PointerButton::Primary));
            }
        }
        if self.fingers.len() < 2 {
            self.prev_mid = None;
            self.prev_dist = None;
        }
        if self.fingers.is_empty() {
            if action != ACTION_CANCEL
                && let Some(t0) = self.multi_tap_start.take()
                && !self.multi_tap_invalidated
                && t0.elapsed() <= MULTI_TAP_MAX_DURATION
            {
                if self.multi_tap_max_fingers == 2 {
                    let m = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
                    out.push(Event::Key { key: Key::Z, physical_key: Some(Key::Z), pressed: true, repeat: false, modifiers: m });
                    out.push(Event::Key { key: Key::Z, physical_key: Some(Key::Z), pressed: false, repeat: false, modifiers: m });
                    self.haptics.push(1);
                } else if self.multi_tap_max_fingers == 3 {
                    let m = Modifiers { ctrl: true, command: true, shift: true, ..Modifiers::NONE };
                    out.push(Event::Key { key: Key::Z, physical_key: Some(Key::Z), pressed: true, repeat: false, modifiers: m });
                    out.push(Event::Key { key: Key::Z, physical_key: Some(Key::Z), pressed: false, repeat: false, modifiers: m });
                    self.haptics.push(1);
                } else if self.multi_tap_max_fingers >= 4 {
                    let n = self.multi_tap_origins.len().max(1) as f32;
                    let sum = self.multi_tap_origins.iter().fold(egui::Vec2::ZERO, |acc, (_, p)| acc + p.to_vec2());
                    self.radial_trigger = Some((sum / n).to_pos2());
                    self.haptics.push(2);
                }
            }
            self.multi_tap_start = None;
            self.multi_tap_max_fingers = 0;
            self.multi_tap_origins.clear();
            self.multi_tap_invalidated = false;
            self.two_finger_active = false;
            self.finger_down = None;
            self.long_press_fired = false;
            self.pending_primary = None;
        }
        if self.primary == Some(id) {
            self.emit_release(pos, out);
            out.push(Event::PointerGone);
        }
    }

    fn upsert_finger(&mut self, id: i32, pos: Pos2) {
        if let Some(entry) = self.fingers.iter_mut().find(|(f, _)| *f == id) {
            entry.1 = pos;
        } else {
            self.fingers.push((id, pos));
        }
    }

    fn upsert_existing_finger(&mut self, id: i32, pos: Pos2) -> bool {
        if let Some(entry) = self.fingers.iter_mut().find(|(f, _)| *f == id) {
            entry.1 = pos;
            true
        } else {
            false
        }
    }

    fn emit_two_finger_wheel_and_zoom(&mut self, out: &mut Vec<Event>) {
        if self.fingers.len() < 2 {
            return;
        }
        let (mid, dist) = two_finger_metrics(&self.fingers);
        out.push(Event::PointerMoved(mid));
        if let Some(pm) = self.prev_mid {
            let delta = mid - pm;
            if delta.length_sq() > 0.01 {
                out.push(Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta,
                    phase: TouchPhase::Move,
                    modifiers: Modifiers::NONE,
                    source: MouseWheelSource::Trackpad,
                });
            }
        }
        if let Some(pd) = self.prev_dist
            && pd > 10.0
            && dist > 10.0
        {
            let ratio = (dist / pd).clamp(0.5, 2.0);
            if (dist - pd).abs() > 3.0 {
                self.multi_tap_invalidated = true;
            }
            if (ratio - 1.0).abs() > 0.002 {
                out.push(Event::Zoom(ratio));
            }
        }
        self.prev_mid = Some(mid);
        self.prev_dist = Some(dist);
    }

    fn handle_mouse(&mut self, batch: &MotionBatch, pos: Pos2, out: &mut Vec<Event>) {
        let id = batch.pointer_id;
        let button = if (batch.buttons & BUTTON_SECONDARY) != 0 {
            PointerButton::Secondary
        } else if (batch.buttons & BUTTON_TERTIARY) != 0 {
            PointerButton::Middle
        } else {
            PointerButton::Primary
        };
        match batch.action {
            ACTION_DOWN => self.emit_press(id, pos, button, out),
            ACTION_MOVE | ACTION_HOVER_MOVE | ACTION_HOVER_ENTER => out.push(Event::PointerMoved(pos)),
            ACTION_UP | ACTION_CANCEL if self.primary == Some(id) => self.emit_release(pos, out),
            ACTION_HOVER_EXIT if self.primary.is_none() => out.push(Event::PointerGone),
            _ => {}
        }
    }

    fn cancel_fingers(&mut self, pos: Pos2, out: &mut Vec<Event>) {
        self.pending_primary = None;
        self.finger_down = None;
        self.long_press_fired = false;
        for (id, _) in std::mem::take(&mut self.fingers) {
            out.push(touch_ev(FINGER_DEVICE, id, TouchPhase::Cancel, pos, None));
            if self.primary == Some(id) {
                self.emit_release(pos, out);
                out.push(Event::PointerGone);
            }
        }
        self.two_finger_active = false;
        self.prev_mid = None;
        self.prev_dist = None;
    }

    fn emit_press(&mut self, id: i32, pos: Pos2, button: PointerButton, out: &mut Vec<Event>) {
        self.primary = Some(id);
        self.button = Some(button);
        out.push(Event::PointerMoved(pos));
        out.push(Event::PointerButton { pos, button, pressed: true, modifiers: Modifiers::NONE });
    }

    fn emit_release(&mut self, pos: Pos2, out: &mut Vec<Event>) {
        self.primary = None;
        if let Some(button) = self.button.take() {
            out.push(Event::PointerButton { pos, button, pressed: false, modifiers: Modifiers::NONE });
        }
    }
}

fn two_finger_metrics(fingers: &[(i32, Pos2)]) -> (Pos2, f32) {
    let (p0, p1) = (fingers[0].1, fingers[1].1);
    let mid = Pos2::new((p0.x + p1.x) * 0.5, (p0.y + p1.y) * 0.5);
    (mid, p0.distance(p1))
}

fn touch_ev(device: TouchDeviceId, id: i32, phase: TouchPhase, pos: Pos2, force: Option<f32>) -> Event {
    Event::Touch { device_id: device, id: TouchId::from(id as u64), phase, pos, force }
}

#[cfg(test)]
mod tests {
    use super::{
        ACTION_DOWN, ACTION_MOVE, ACTION_POINTER_DOWN, ACTION_UP, AndroidPointers, BUTTON_STYLUS_PRIMARY, FINGER_DEVICE,
        LONG_PRESS_DELAY, MotionBatch, MotionSample, TOOL_TYPE_FINGER, TOOL_TYPE_STYLUS,
    };
    use egui::{Event, PointerButton, TouchPhase};
    use std::time::{Duration, Instant};

    fn sample(x: f32, y: f32, pressure: f32) -> MotionSample {
        MotionSample { x_px: x, y_px: y, pressure, tilt_rad: 0.0, orientation_rad: 0.0 }
    }

    #[test]
    fn palm_rejection_cancels_fingers_when_stylus_arrives() {
        let mut ptrs = AndroidPointers::default();
        ptrs.push_batch(MotionBatch {
            action: ACTION_DOWN,
            pointer_id: 1,
            tool_type: TOOL_TYPE_FINGER,
            buttons: 0,
            samples: vec![sample(100.0, 100.0, 1.0)],
        });
        ptrs.drain_events(1.0);

        ptrs.push_batch(MotionBatch {
            action: ACTION_DOWN,
            pointer_id: 2,
            tool_type: TOOL_TYPE_STYLUS,
            buttons: BUTTON_STYLUS_PRIMARY,
            samples: vec![sample(200.0, 200.0, 0.7)],
        });
        let evs = ptrs.drain_events(2.0);
        assert!(evs.iter().any(|e| matches!(e, Event::Touch { device_id, phase: TouchPhase::Cancel, .. } if *device_id == FINGER_DEVICE)));
        assert!(evs.iter().any(|e| matches!(e, Event::PointerButton { button: PointerButton::Secondary, pressed: true, .. })));
    }

    #[test]
    fn two_finger_pinch_within_45ms_never_emits_primary_press() {
        let mut ptrs = AndroidPointers::default();
        ptrs.push_batch(MotionBatch {
            action: ACTION_DOWN,
            pointer_id: 1,
            tool_type: TOOL_TYPE_FINGER,
            buttons: 0,
            samples: vec![sample(100.0, 200.0, 1.0)],
        });
        let ev1 = ptrs.drain_events(1.0);
        assert!(!ev1.iter().any(|e| matches!(e, Event::PointerButton { pressed: true, .. })));

        ptrs.push_batch(MotionBatch {
            action: ACTION_POINTER_DOWN,
            pointer_id: 2,
            tool_type: TOOL_TYPE_FINGER,
            buttons: 0,
            samples: vec![sample(200.0, 200.0, 1.0)],
        });
        let ev2 = ptrs.drain_events(1.0);
        assert!(!ev2.iter().any(|e| matches!(e, Event::PointerButton { .. })));

        ptrs.push_batch(MotionBatch {
            action: ACTION_MOVE,
            pointer_id: 1,
            tool_type: TOOL_TYPE_FINGER,
            buttons: 0,
            samples: vec![sample(80.0, 160.0, 1.0)],
        });
        ptrs.push_batch(MotionBatch {
            action: ACTION_MOVE,
            pointer_id: 2,
            tool_type: TOOL_TYPE_FINGER,
            buttons: 0,
            samples: vec![sample(240.0, 160.0, 1.0)],
        });
        let ev3 = ptrs.drain_events(1.0);
        assert!(ev3.iter().any(|e| matches!(e, Event::Zoom(z) if *z > 1.0)));
    }

    #[test]
    fn fast_tap_emits_press_then_deferred_release_next_frame() {
        let mut ptrs = AndroidPointers::default();
        ptrs.push_batch(MotionBatch {
            action: ACTION_DOWN,
            pointer_id: 1,
            tool_type: TOOL_TYPE_FINGER,
            buttons: 0,
            samples: vec![sample(50.0, 60.0, 1.0)],
        });
        ptrs.drain_events(1.0);
        ptrs.push_batch(MotionBatch {
            action: ACTION_UP,
            pointer_id: 1,
            tool_type: TOOL_TYPE_FINGER,
            buttons: 0,
            samples: vec![sample(50.0, 60.0, 0.0)],
        });
        let ev_up = ptrs.drain_events(1.0);
        assert!(ev_up.iter().any(|e| matches!(e, Event::PointerButton { button: PointerButton::Primary, pressed: true, .. })));
        assert!(!ev_up.iter().any(|e| matches!(e, Event::PointerButton { button: PointerButton::Primary, pressed: false, .. })));

        let ev_next = ptrs.drain_events(1.0);
        assert!(ev_next.iter().any(|e| matches!(e, Event::PointerButton { button: PointerButton::Primary, pressed: false, .. })));
    }

    #[test]
    fn long_press_emits_secondary_and_swallows_finger_lift() {
        let mut ptrs = AndroidPointers::default();
        ptrs.push_batch(MotionBatch {
            action: ACTION_DOWN,
            pointer_id: 1,
            tool_type: TOOL_TYPE_FINGER,
            buttons: 0,
            samples: vec![sample(120.0, 140.0, 1.0)],
        });
        ptrs.drain_events(1.0);
        if let Some((_, _, t0)) = &mut ptrs.finger_down {
            *t0 = Instant::now() - (LONG_PRESS_DELAY + Duration::from_millis(10));
        }
        let lp_evs = ptrs.drain_events(1.0);
        assert!(lp_evs.iter().any(|e| matches!(e, Event::PointerButton { button: PointerButton::Secondary, pressed: true, .. })));

        ptrs.push_batch(MotionBatch {
            action: ACTION_UP,
            pointer_id: 1,
            tool_type: TOOL_TYPE_FINGER,
            buttons: 0,
            samples: vec![sample(120.0, 140.0, 0.0)],
        });
        let lift_evs = ptrs.drain_events(1.0);
        assert!(lift_evs.iter().any(|e| matches!(e, Event::PointerButton { button: PointerButton::Secondary, pressed: false, .. })));
        assert!(!lift_evs.iter().any(|e| matches!(e, Event::Touch { phase: TouchPhase::End, .. })));
    }

    #[test]
    fn two_finger_quick_tap_emits_undo() {
        let mut ptrs = AndroidPointers::default();
        ptrs.push_batch(MotionBatch { action: ACTION_DOWN, pointer_id: 1, tool_type: TOOL_TYPE_FINGER, buttons: 0, samples: vec![sample(100.0, 100.0, 1.0)] });
        ptrs.push_batch(MotionBatch { action: ACTION_POINTER_DOWN, pointer_id: 2, tool_type: TOOL_TYPE_FINGER, buttons: 0, samples: vec![sample(180.0, 100.0, 1.0)] });
        ptrs.drain_events(1.0);
        ptrs.push_batch(MotionBatch { action: super::ACTION_POINTER_UP, pointer_id: 2, tool_type: TOOL_TYPE_FINGER, buttons: 0, samples: vec![sample(182.0, 101.0, 0.0)] });
        ptrs.push_batch(MotionBatch { action: ACTION_UP, pointer_id: 1, tool_type: TOOL_TYPE_FINGER, buttons: 0, samples: vec![sample(101.0, 100.0, 0.0)] });
        let evs = ptrs.drain_events(1.0);
        assert!(evs.iter().any(|e| matches!(e, Event::Key { key: egui::Key::Z, pressed: true, modifiers, .. } if modifiers.ctrl && !modifiers.shift)));
    }

    #[test]
    fn three_finger_quick_tap_emits_redo() {
        let mut ptrs = AndroidPointers::default();
        ptrs.push_batch(MotionBatch { action: ACTION_DOWN, pointer_id: 1, tool_type: TOOL_TYPE_FINGER, buttons: 0, samples: vec![sample(100.0, 100.0, 1.0)] });
        ptrs.push_batch(MotionBatch { action: ACTION_POINTER_DOWN, pointer_id: 2, tool_type: TOOL_TYPE_FINGER, buttons: 0, samples: vec![sample(160.0, 100.0, 1.0)] });
        ptrs.push_batch(MotionBatch { action: ACTION_POINTER_DOWN, pointer_id: 3, tool_type: TOOL_TYPE_FINGER, buttons: 0, samples: vec![sample(220.0, 100.0, 1.0)] });
        ptrs.drain_events(1.0);
        ptrs.push_batch(MotionBatch { action: super::ACTION_POINTER_UP, pointer_id: 3, tool_type: TOOL_TYPE_FINGER, buttons: 0, samples: vec![sample(220.0, 100.0, 0.0)] });
        ptrs.push_batch(MotionBatch { action: super::ACTION_POINTER_UP, pointer_id: 2, tool_type: TOOL_TYPE_FINGER, buttons: 0, samples: vec![sample(160.0, 100.0, 0.0)] });
        ptrs.push_batch(MotionBatch { action: ACTION_UP, pointer_id: 1, tool_type: TOOL_TYPE_FINGER, buttons: 0, samples: vec![sample(100.0, 100.0, 0.0)] });
        let evs = ptrs.drain_events(1.0);
        assert!(evs.iter().any(|e| matches!(e, Event::Key { key: egui::Key::Z, pressed: true, modifiers, .. } if modifiers.ctrl && modifiers.shift)));
    }

    #[test]
    fn four_finger_quick_tap_triggers_radial_menu() {
        let mut ptrs = AndroidPointers::default();
        for (id, x) in [(1, 100.0), (2, 160.0), (3, 220.0), (4, 280.0)] {
            let action = if id == 1 { ACTION_DOWN } else { ACTION_POINTER_DOWN };
            ptrs.push_batch(MotionBatch { action, pointer_id: id, tool_type: TOOL_TYPE_FINGER, buttons: 0, samples: vec![sample(x, 200.0, 1.0)] });
        }
        ptrs.drain_events(1.0);
        for (id, x) in [(4, 280.0), (3, 220.0), (2, 160.0), (1, 100.0)] {
            let action = if id == 1 { ACTION_UP } else { super::ACTION_POINTER_UP };
            ptrs.push_batch(MotionBatch { action, pointer_id: id, tool_type: TOOL_TYPE_FINGER, buttons: 0, samples: vec![sample(x, 200.0, 0.0)] });
        }
        ptrs.drain_events(1.0);
        let center = ptrs.take_radial_trigger().expect("4-finger tap triggers radial menu");
        assert!((center.x - 190.0).abs() < 1.0 && (center.y - 200.0).abs() < 1.0);
    }
}
