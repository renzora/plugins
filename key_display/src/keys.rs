//! Turning key presses into the words a viewer reads.
//!
//! Labels come from the physical key (`KeyCode`), not from the character the
//! layout produced. With Ctrl held, Windows reports the *control character* as
//! the logical key (Ctrl+S arrives as `\u{13}`), so reading the logical key
//! would print garbage for exactly the chords a tutorial most wants to show.
//! The cost is that a non-QWERTY layout shows the QWERTY name of the key, which
//! is the same trade every shortcut list in the editor already makes.

use bevy::input::keyboard::KeyCode;
use bevy::input::mouse::MouseButton;

/// The four modifier groups, left and right folded together. A viewer wants to
/// know that Shift was held, not which one.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Modifier {
    Ctrl,
    Shift,
    Alt,
    Super,
}

impl Modifier {
    /// The fixed order chords are written in, so the same chord always reads
    /// the same way whichever key went down first.
    pub const ORDER: [Modifier; 4] = [Modifier::Ctrl, Modifier::Shift, Modifier::Alt, Modifier::Super];

    pub fn of(key: KeyCode) -> Option<Modifier> {
        match key {
            KeyCode::ControlLeft | KeyCode::ControlRight => Some(Modifier::Ctrl),
            KeyCode::ShiftLeft | KeyCode::ShiftRight => Some(Modifier::Shift),
            KeyCode::AltLeft | KeyCode::AltRight => Some(Modifier::Alt),
            KeyCode::SuperLeft | KeyCode::SuperRight => Some(Modifier::Super),
            _ => None,
        }
    }

    pub fn keys(self) -> [KeyCode; 2] {
        match self {
            Modifier::Ctrl => [KeyCode::ControlLeft, KeyCode::ControlRight],
            Modifier::Shift => [KeyCode::ShiftLeft, KeyCode::ShiftRight],
            Modifier::Alt => [KeyCode::AltLeft, KeyCode::AltRight],
            Modifier::Super => [KeyCode::SuperLeft, KeyCode::SuperRight],
        }
    }

    /// What the key is called on the platform the viewer is probably on.
    pub fn label(self) -> &'static str {
        match self {
            Modifier::Ctrl => "Ctrl",
            Modifier::Shift => "Shift",
            Modifier::Alt if cfg!(target_os = "macos") => "Option",
            Modifier::Alt => "Alt",
            Modifier::Super if cfg!(target_os = "macos") => "Cmd",
            Modifier::Super if cfg!(windows) => "Win",
            Modifier::Super => "Super",
        }
    }
}

/// The label for a non-modifier key, or `None` for a key not worth showing
/// (an unidentified scancode).
pub fn key_label(key: KeyCode) -> Option<String> {
    use KeyCode::*;
    let s = match key {
        KeyA => "A", KeyB => "B", KeyC => "C", KeyD => "D", KeyE => "E", KeyF => "F",
        KeyG => "G", KeyH => "H", KeyI => "I", KeyJ => "J", KeyK => "K", KeyL => "L",
        KeyM => "M", KeyN => "N", KeyO => "O", KeyP => "P", KeyQ => "Q", KeyR => "R",
        KeyS => "S", KeyT => "T", KeyU => "U", KeyV => "V", KeyW => "W", KeyX => "X",
        KeyY => "Y", KeyZ => "Z",
        Digit0 => "0", Digit1 => "1", Digit2 => "2", Digit3 => "3", Digit4 => "4",
        Digit5 => "5", Digit6 => "6", Digit7 => "7", Digit8 => "8", Digit9 => "9",
        Numpad0 => "Num 0", Numpad1 => "Num 1", Numpad2 => "Num 2", Numpad3 => "Num 3",
        Numpad4 => "Num 4", Numpad5 => "Num 5", Numpad6 => "Num 6", Numpad7 => "Num 7",
        Numpad8 => "Num 8", Numpad9 => "Num 9",
        NumpadAdd => "Num +", NumpadSubtract => "Num -", NumpadMultiply => "Num *",
        NumpadDivide => "Num /", NumpadDecimal => "Num .", NumpadEnter => "Num Enter",
        F1 => "F1", F2 => "F2", F3 => "F3", F4 => "F4", F5 => "F5", F6 => "F6",
        F7 => "F7", F8 => "F8", F9 => "F9", F10 => "F10", F11 => "F11", F12 => "F12",
        Space => "Space", Enter => "Enter", Escape => "Esc", Tab => "Tab",
        Backspace => "Backspace", Delete => "Del", Insert => "Ins",
        Home => "Home", End => "End", PageUp => "PgUp", PageDown => "PgDn",
        ArrowUp => "\u{2191}", ArrowDown => "\u{2193}", ArrowLeft => "\u{2190}", ArrowRight => "\u{2192}",
        CapsLock => "Caps", NumLock => "NumLk", ScrollLock => "ScrLk",
        PrintScreen => "PrtSc", Pause => "Pause", ContextMenu => "Menu",
        Minus => "-", Equal => "=", BracketLeft => "[", BracketRight => "]",
        Backslash => "\\", Semicolon => ";", Quote => "'", Backquote => "`",
        Comma => ",", Period => ".", Slash => "/", IntlBackslash => "\\",
        Unidentified(_) => return None,
        // Anything rarer than the above (media keys, IME keys) still gets a
        // readable name: the variant name, which is what Bevy calls it.
        other => return Some(format!("{other:?}")),
    };
    Some(s.to_string())
}

pub fn mouse_label(button: MouseButton) -> String {
    match button {
        MouseButton::Left => "LMB".into(),
        MouseButton::Right => "RMB".into(),
        MouseButton::Middle => "MMB".into(),
        MouseButton::Back => "Mouse Back".into(),
        MouseButton::Forward => "Mouse Fwd".into(),
        MouseButton::Other(n) => format!("Mouse {n}"),
    }
}
