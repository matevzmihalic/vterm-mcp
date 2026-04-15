use crate::error::{Result, VtermError};
use libghostty_vt::key::{Key, Mods};

#[derive(Debug, Clone)]
pub struct KeyPress {
    pub key: Key,
    pub mods: Mods,
    pub utf8: Option<String>,
}

/// Parse a key notation token like "Enter", "C-c", "M-S-Home", "a", "Space".
pub fn parse(s: &str) -> Result<KeyPress> {
    let mut mods = Mods::empty();
    let mut rest = s;
    loop {
        let Some((prefix, tail)) = rest.split_once('-') else {
            break;
        };
        if tail.is_empty() {
            break;
        }
        match prefix {
            "C" => mods |= Mods::CTRL,
            "S" => mods |= Mods::SHIFT,
            "M" | "A" => mods |= Mods::ALT,
            "D" | "Super" => mods |= Mods::SUPER,
            _ => break,
        }
        rest = tail;
    }

    let (key, utf8) = named_key(rest)
        .map(|k| (k, None))
        .or_else(|| char_key(rest))
        .ok_or_else(|| VtermError::InvalidKey(s.to_string()))?;

    Ok(KeyPress { key, mods, utf8 })
}

fn named_key(s: &str) -> Option<Key> {
    Some(match s {
        "Enter" | "Return" | "CR" => Key::Enter,
        "Tab" => Key::Tab,
        "Esc" | "Escape" => Key::Escape,
        "Backspace" | "BS" => Key::Backspace,
        "Delete" | "Del" => Key::Delete,
        "Up" | "ArrowUp" => Key::ArrowUp,
        "Down" | "ArrowDown" => Key::ArrowDown,
        "Left" | "ArrowLeft" => Key::ArrowLeft,
        "Right" | "ArrowRight" => Key::ArrowRight,
        "Home" => Key::Home,
        "End" => Key::End,
        "PageUp" | "PgUp" => Key::PageUp,
        "PageDown" | "PgDn" => Key::PageDown,
        "Insert" | "Ins" => Key::Insert,
        "Space" => Key::Space,
        "F1" => Key::F1,
        "F2" => Key::F2,
        "F3" => Key::F3,
        "F4" => Key::F4,
        "F5" => Key::F5,
        "F6" => Key::F6,
        "F7" => Key::F7,
        "F8" => Key::F8,
        "F9" => Key::F9,
        "F10" => Key::F10,
        "F11" => Key::F11,
        "F12" => Key::F12,
        _ => return None,
    })
}

fn char_key(s: &str) -> Option<(Key, Option<String>)> {
    let mut chars = s.chars();
    let c = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    let key = match c.to_ascii_lowercase() {
        'a' => Key::A,
        'b' => Key::B,
        'c' => Key::C,
        'd' => Key::D,
        'e' => Key::E,
        'f' => Key::F,
        'g' => Key::G,
        'h' => Key::H,
        'i' => Key::I,
        'j' => Key::J,
        'k' => Key::K,
        'l' => Key::L,
        'm' => Key::M,
        'n' => Key::N,
        'o' => Key::O,
        'p' => Key::P,
        'q' => Key::Q,
        'r' => Key::R,
        's' => Key::S,
        't' => Key::T,
        'u' => Key::U,
        'v' => Key::V,
        'w' => Key::W,
        'x' => Key::X,
        'y' => Key::Y,
        'z' => Key::Z,
        '0' => Key::Digit0,
        '1' => Key::Digit1,
        '2' => Key::Digit2,
        '3' => Key::Digit3,
        '4' => Key::Digit4,
        '5' => Key::Digit5,
        '6' => Key::Digit6,
        '7' => Key::Digit7,
        '8' => Key::Digit8,
        '9' => Key::Digit9,
        ' ' => Key::Space,
        '-' => Key::Minus,
        '=' => Key::Equal,
        '[' => Key::BracketLeft,
        ']' => Key::BracketRight,
        '\\' => Key::Backslash,
        ';' => Key::Semicolon,
        '\'' => Key::Quote,
        ',' => Key::Comma,
        '.' => Key::Period,
        '/' => Key::Slash,
        '`' => Key::Backquote,
        _ => return Some((Key::Unidentified, Some(c.to_string()))),
    };
    Some((key, Some(c.to_string())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_plain() {
        let k = parse("a").unwrap();
        assert_eq!(k.key, Key::A);
        assert_eq!(k.mods, Mods::empty());
    }

    #[test]
    fn parse_ctrl_c() {
        let k = parse("C-c").unwrap();
        assert_eq!(k.key, Key::C);
        assert!(k.mods.contains(Mods::CTRL));
    }

    #[test]
    fn parse_named() {
        assert_eq!(parse("Enter").unwrap().key, Key::Enter);
        assert_eq!(parse("F5").unwrap().key, Key::F5);
    }

    #[test]
    fn parse_chord() {
        let k = parse("C-S-Home").unwrap();
        assert_eq!(k.key, Key::Home);
        assert!(k.mods.contains(Mods::CTRL | Mods::SHIFT));
    }

    #[test]
    fn parse_invalid() {
        assert!(parse("Nonsense").is_err());
    }
}
