//! Portable Android keycode, modifier, and safe-area helpers (unit-tested on host).

use egui::{Key, Modifiers, SafeAreaInsets};

/// Android `KeyEvent` modifier masks.
const META_SHIFT_ON: i32 = 0x1;
const META_ALT_ON: i32 = 0x2;
const META_CTRL_ON: i32 = 0x1000;
const META_META_ON: i32 = 0x10000;

/// Map an Android `KeyEvent.KEYCODE_*` constant to an `egui::Key`.
pub fn android_key_to_egui(key_code: i32) -> Option<Key> {
    match key_code {
        19 => Some(Key::ArrowUp),
        20 => Some(Key::ArrowDown),
        21 => Some(Key::ArrowLeft),
        22 => Some(Key::ArrowRight),
        61 => Some(Key::Tab),
        62 => Some(Key::Space),
        66 => Some(Key::Enter),
        67 => Some(Key::Backspace),
        111 => Some(Key::Escape),
        112 => Some(Key::Delete),
        55 => Some(Key::Comma),
        56 => Some(Key::Period),
        69 => Some(Key::Minus),
        70 => Some(Key::Equals),
        71 => Some(Key::OpenBracket),
        72 => Some(Key::CloseBracket),
        73 => Some(Key::Backslash),
        74 => Some(Key::Semicolon),
        75 => Some(Key::Quote),
        76 => Some(Key::Slash),
        81 => Some(Key::Plus),
        92 => Some(Key::PageUp),
        93 => Some(Key::PageDown),
        131..=142 => function_key(key_code - 131),
        122 => Some(Key::Home),
        123 => Some(Key::End),
        29..=54 => letter_key(key_code - 29),
        7..=16 => digit_key(key_code - 7),
        _ => None,
    }
}

fn letter_key(offset: i32) -> Option<Key> {
    const LETTERS: [Key; 26] = [
        Key::A, Key::B, Key::C, Key::D, Key::E, Key::F, Key::G, Key::H, Key::I, Key::J, Key::K, Key::L, Key::M,
        Key::N, Key::O, Key::P, Key::Q, Key::R, Key::S, Key::T, Key::U, Key::V, Key::W, Key::X, Key::Y, Key::Z,
    ];
    usize::try_from(offset).ok().and_then(|idx| LETTERS.get(idx).copied())
}

fn function_key(offset: i32) -> Option<Key> {
    const FKEYS: [Key; 12] = [
        Key::F1, Key::F2, Key::F3, Key::F4, Key::F5, Key::F6,
        Key::F7, Key::F8, Key::F9, Key::F10, Key::F11, Key::F12,
    ];
    usize::try_from(offset).ok().and_then(|idx| FKEYS.get(idx).copied())
}

fn digit_key(offset: i32) -> Option<Key> {
    const DIGITS: [Key; 10] = [
        Key::Num0, Key::Num1, Key::Num2, Key::Num3, Key::Num4,
        Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9,
    ];
    usize::try_from(offset).ok().and_then(|idx| DIGITS.get(idx).copied())
}

/// Convert Android `KeyEvent.getMetaState()` flags into `egui::Modifiers`.
pub fn android_meta_to_modifiers(meta: i32) -> Modifiers {
    let ctrl = (meta & META_CTRL_ON) != 0;
    let mac_cmd = (meta & META_META_ON) != 0;
    Modifiers {
        alt: (meta & META_ALT_ON) != 0,
        ctrl,
        shift: (meta & META_SHIFT_ON) != 0,
        mac_cmd,
        command: ctrl || mac_cmd,
    }
}

/// Convert physical pixel safe-area insets `[left, top, right, bottom]` into logical `SafeAreaInsets`.
pub fn safe_area_from_px(insets_px: [f32; 4], pixels_per_point: f32) -> SafeAreaInsets {
    let scale = pixels_per_point.max(1.0);
    SafeAreaInsets(egui::epaint::MarginF32 {
        left: insets_px[0] / scale,
        top: insets_px[1] / scale,
        right: insets_px[2] / scale,
        bottom: insets_px[3] / scale,
    })
}

#[cfg(test)]
mod tests {
    use super::{android_key_to_egui, android_meta_to_modifiers, safe_area_from_px};
    use egui::Key;

    #[test]
    fn maps_common_keys() {
        assert_eq!(android_key_to_egui(62), Some(Key::Space));
        assert_eq!(android_key_to_egui(66), Some(Key::Enter));
        assert_eq!(android_key_to_egui(111), Some(Key::Escape));
        assert_eq!(android_key_to_egui(29), Some(Key::A));
        assert_eq!(android_key_to_egui(54), Some(Key::Z));
        assert_eq!(android_key_to_egui(7), Some(Key::Num0));
        assert_eq!(android_key_to_egui(999), None);
    }

    #[test]
    fn maps_modifiers() {
        let mods = android_meta_to_modifiers(0x1001);
        assert!(mods.ctrl);
        assert!(mods.shift);
        assert!(mods.command);
        assert!(!mods.alt);
    }

    #[test]
    fn scales_safe_area_insets() {
        let insets = safe_area_from_px([16.0, 48.0, 16.0, 32.0], 2.0);
        assert_eq!(insets.0.left, 8.0);
        assert_eq!(insets.0.top, 24.0);
        assert_eq!(insets.0.right, 8.0);
        assert_eq!(insets.0.bottom, 16.0);
    }
}
