//! Mouse and keyboard: not written for Linux yet.

use std::time::Instant;

use anyhow::{Result, bail};

use crate::i18n::Msg;
use crate::sys::input::Button;

pub fn move_to(_x: i32, _y: i32) -> Result<()> {
    super::not_yet()
}

pub fn click(_x: i32, _y: i32, _button: Button, _count: u32) -> Result<()> {
    super::not_yet()
}

pub fn drag(_from: (i32, i32), _to: (i32, i32)) -> Result<()> {
    super::not_yet()
}

pub fn hold_down(_x: i32, _y: i32) -> Result<()> {
    super::not_yet()
}

pub fn hold_up(_x: i32, _y: i32) -> Result<()> {
    super::not_yet()
}

pub fn let_go(_button: Button) -> Result<()> {
    super::not_yet()
}

pub fn pointer_to(_x: i32, _y: i32) -> Result<()> {
    super::not_yet()
}

pub fn press(_x: i32, _y: i32, _button: Button) -> Result<()> {
    super::not_yet()
}

pub fn release(_x: i32, _y: i32, _button: Button) -> Result<()> {
    super::not_yet()
}

pub fn wheel(_x: i32, _y: i32, _units: i32) -> Result<()> {
    super::not_yet()
}

pub fn scroll(_x: i32, _y: i32, _notches: i32) -> Result<()> {
    super::not_yet()
}

pub fn type_text(_text: &str) -> Result<()> {
    super::not_yet()
}

pub fn hotkey(combo: &str) -> Result<()> {
    for name in combo.split('+') {
        vk_from_name(name.trim())?;
    }
    super::not_yet()
}

/// A clock in milliseconds that goes round, to tell which input came first.
pub fn tick() -> u32 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u32
}

/// When somebody last touched the mouse or the keyboard, on `tick`'s clock.
pub fn last_input_tick() -> u32 {
    0
}

/// How long nobody has. Not known yet, which counts as somebody being there.
pub fn idle_ms() -> u32 {
    0
}

pub fn wake_display() -> Result<()> {
    super::not_yet()
}

/// The key a name in a shortcut stands for, as the kernel numbers them (`KEY_*` in input-event-codes.h). Letters
/// are where a US keyboard has them; which key types a letter on this one's layout is the compositor's to say.
pub fn vk_from_name(name: &str) -> Result<u32> {
    let n = name.to_lowercase();
    Ok(match n.as_str() {
        "ctrl" | "control" | "ctl" => 29,
        "alt" => 56,
        "shift" => 42,
        "win" | "windows" | "super" | "meta" | "cmd" => 125,
        "enter" | "return" => 28,
        "esc" | "escape" => 1,
        "tab" => 15,
        "space" | "spacebar" => 57,
        "backspace" | "bksp" => 14,
        "delete" | "del" => 111,
        "insert" | "ins" => 110,
        "home" => 102,
        "end" => 107,
        "pageup" | "pgup" => 104,
        "pagedown" | "pgdn" => 109,
        "up" => 103,
        "down" => 108,
        "left" => 105,
        "right" => 106,
        "printscreen" | "prtsc" => 99,
        "capslock" => 58,
        "menu" | "apps" => 127,
        _ => {
            if let Some(num) = n.strip_prefix('f').and_then(|d| d.parse::<u32>().ok()) {
                match num {
                    1..=10 => return Ok(58 + num),
                    11 | 12 => return Ok(76 + num),
                    13..=24 => return Ok(170 + num),
                    _ => {}
                }
            }
            const ROWS: [(&str, u32); 4] = [("1234567890", 2), ("qwertyuiop", 16), ("asdfghjkl", 30), ("zxcvbnm", 44)];
            let place = |c: char| ROWS.iter().find_map(|(row, first)| Some(first + row.find(c)? as u32));
            let mut chars = n.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => match place(c) {
                    Some(key) => key,
                    None => bail!(Msg::new("err.key_not_in_layout").with("char", c.to_string())),
                },
                _ => bail!(Msg::new("err.unknown_key").with("key", name)),
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_names() {
        let key = |name| vk_from_name(name).unwrap();
        assert_eq!((key("ctrl"), key("Enter"), key("win")), (29, 28, 125));
        assert_eq!((key("f1"), key("f4"), key("f10"), key("f11"), key("f12"), key("f13"), key("f24")), (59, 62, 68, 87, 88, 183, 194));
        assert_eq!((key("c"), key("7"), key("0"), key("P"), key("l")), (46, 8, 11, 25, 38));
        assert!(vk_from_name("f25").is_err());
        assert!(vk_from_name("unknown").is_err());
    }
}
