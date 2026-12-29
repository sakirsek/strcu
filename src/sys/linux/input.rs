//! Mouse and keyboard, through KWin (kwin.rs). It takes them as if they came from a device of the computer, on the lock
//! screen too.
//!
//! Text is sent character by character as what it is, not as the key that types it: KWin finds that key on the
//! keyboard layout in use, and lends the layout one for a character it does not have.

use std::sync::OnceLock;
use std::time::{Duration, Instant};
use std::thread;

use anyhow::{Result, bail};

use super::keymap;
use super::kwin::{self, OrgKdeKwinFakeInput as Fake};
use crate::i18n::Msg;
use crate::sys::input::Button;

/// The wheel: how much of KWin's scrolling the apps take for one notch (GTK, Qt and Chrome agree on it).
const NOTCH: f64 = 10.0;
const ENTER: u32 = 28;
const TAB: u32 = 15;

/// Sends it, and waits until KWin has done it.
fn send(f: impl FnOnce(&Fake)) -> Result<()> {
    let k = kwin::get()?;
    f(&k.fake);
    k.settle()
}

/// Moves there (a real pixel) and does the rest in one go.
fn send_at(x: i32, y: i32, f: impl FnOnce(&Fake)) -> Result<()> {
    let (lx, ly) = kwin::get()?.screens().logical(x, y);
    send(|fake| {
        fake.pointer_motion_absolute(lx, ly);
        f(fake);
    })
}

/// The kernel's number of a button (`BTN_*` in input-event-codes.h).
fn code(button: Button) -> u32 {
    match button {
        Button::Left => 0x110,
        Button::Right => 0x111,
        Button::Middle => 0x112,
    }
}

pub fn move_to(x: i32, y: i32) -> Result<()> {
    send_at(x, y, |_| ())
}

pub fn click(x: i32, y: i32, button: Button, count: u32) -> Result<()> {
    move_to(x, y)?;
    thread::sleep(Duration::from_millis(30));
    for i in 0..count.max(1) {
        send(|fake| {
            fake.button(code(button), 1);
            fake.button(code(button), 0);
        })?;
        if i + 1 < count {
            thread::sleep(Duration::from_millis(60)); // well under the double-click time (400 ms by default)
        }
    }
    Ok(())
}

/// Holds the left button at `from`, moves to `to` in small steps and lets go there. The button is let go even
/// if a move fails, so it is never left held down.
pub fn drag(from: (i32, i32), to: (i32, i32)) -> Result<()> {
    move_to(from.0, from.1)?;
    thread::sleep(Duration::from_millis(40));
    press(from.0, from.1, Button::Left)?;
    thread::sleep(Duration::from_millis(80));
    const STEPS: i32 = 12;
    let moved = (1..=STEPS).try_for_each(|i| {
        let x = from.0 + (to.0 - from.0) * i / STEPS;
        let y = from.1 + (to.1 - from.1) * i / STEPS;
        thread::sleep(Duration::from_millis(20));
        pointer_to(x, y)
    });
    thread::sleep(Duration::from_millis(80));
    let up = let_go(Button::Left);
    moved.and(up)
}

/// Presses the left button at a point and keeps it held: a drag the phone steers with `pointer_to` and ends
/// with `hold_up`.
pub fn hold_down(x: i32, y: i32) -> Result<()> {
    move_to(x, y)?;
    thread::sleep(Duration::from_millis(30));
    press(x, y, Button::Left)
}

/// Lets go at the point (also if the last move fails).
pub fn hold_up(x: i32, y: i32) -> Result<()> {
    let moved = pointer_to(x, y);
    thread::sleep(Duration::from_millis(30));
    let up = let_go(Button::Left);
    moved.and(up)
}

/// Lets go of a held button wherever the pointer is.
pub fn let_go(button: Button) -> Result<()> {
    send(|fake| fake.button(code(button), 0))
}

// A mouse on the phone or tablet, used as the computer's own: every move, press, release and wheel turn is
// passed on as it comes, each in one go with the move to its point.

pub fn pointer_to(x: i32, y: i32) -> Result<()> {
    move_to(x, y)
}

pub fn press(x: i32, y: i32, button: Button) -> Result<()> {
    send_at(x, y, |fake| fake.button(code(button), 1))
}

pub fn release(x: i32, y: i32, button: Button) -> Result<()> {
    send_at(x, y, |fake| fake.button(code(button), 0))
}

/// `units`: 120 to a wheel notch, positive up; a touchpad gives less.
pub fn wheel(x: i32, y: i32, units: i32) -> Result<()> {
    // KWin counts down as positive
    send_at(x, y, |fake| fake.axis(0, -units as f64 / 120.0 * NOTCH))
}

/// Positive `notches` scrolls up, negative down.
pub fn scroll(x: i32, y: i32, notches: i32) -> Result<()> {
    move_to(x, y)?;
    thread::sleep(Duration::from_millis(30));
    // One by one, as a wheel gives them: some apps take one turn for one step, however far it went
    (0..notches.unsigned_abs()).try_for_each(|_| wheel(x, y, 120 * notches.signum()))
}

fn tap(fake: &Fake, key: u32) {
    fake.keyboard_key(key, 1);
    fake.keyboard_key(key, 0);
}

pub fn type_text(text: &str) -> Result<()> {
    for ch in text.chars() {
        match ch {
            '\r' => continue,
            '\n' => send(|fake| tap(fake, ENTER))?,
            '\t' => send(|fake| tap(fake, TAB))?,
            _ => {
                let symbol = keymap::symbol(ch);
                send(|fake| {
                    fake.keyboard_keysym(symbol, 1);
                    fake.keyboard_keysym(symbol, 0);
                })?;
            }
        }
        thread::sleep(Duration::from_millis(4));
    }
    Ok(())
}

/// Combinations like "ctrl+shift+esc", "alt+f4", "enter", "win+r".
pub fn hotkey(combo: &str) -> Result<()> {
    let keys = combo.split('+').map(|p| vk_from_name(p.trim())).collect::<Result<Vec<_>>>()?;
    send(|fake| {
        keys.iter().for_each(|&k| fake.keyboard_key(k, 1));
        keys.iter().rev().for_each(|&k| fake.keyboard_key(k, 0));
    })
}

/// The start of `tick`'s clock.
fn start() -> Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    *START.get_or_init(Instant::now)
}

/// A clock in milliseconds that goes round (compare with `wrapping_sub`), to tell which input came first.
pub fn tick() -> u32 {
    start().elapsed().as_millis() as u32
}

/// When the last mouse or keyboard input arrived, on the `tick` clock. Counts input sent by programs too, and is
/// about a tenth of a second behind.
pub fn last_input_tick() -> u32 {
    tick().wrapping_sub(idle_ms())
}

/// Milliseconds since the last mouse or keyboard input. Not known, it counts as somebody being there.
pub fn idle_ms() -> u32 {
    kwin::get().map_or(0, |k| k.touched().elapsed().as_millis() as u32)
}

/// KDE turns the display off after a minute without input at the soonest.
const MAY_BE_DARK_MS: u32 = 60_000;

/// Turns the display on again if it may have gone off for want of input, as a touch of the mouse does: a move
/// that goes nowhere.
pub fn wake_display() -> Result<()> {
    if idle_ms() < MAY_BE_DARK_MS {
        return Ok(());
    }
    send(|fake| fake.pointer_motion(0.0, 0.0))
}

/// The key a name in a shortcut stands for, as the kernel numbers them (`KEY_*` in input-event-codes.h). A letter is
/// the key that types it on the keyboard layout in use.
pub fn vk_from_name(name: &str) -> Result<u32> {
    let layout = kwin::get().ok().and_then(|k| k.layout());
    key_on(layout.as_deref(), name)
}

/// The same on a given layout; without one, letters are where a US keyboard has them.
fn key_on(layout: Option<&[u8]>, name: &str) -> Result<u32> {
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
            let on_layout = |c: char| layout.and_then(|l| keymap::key(l, c));
            let mut chars = n.chars();
            match (chars.next(), chars.next()) {
                // A layout may have none of them (Greek, Russian): there the shortcuts are on the US ones
                (Some(c), None) => match on_layout(c).or_else(|| place(c)) {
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
        let key = |name| key_on(None, name).unwrap();
        assert_eq!((key("ctrl"), key("Enter"), key("win")), (29, 28, 125));
        assert_eq!((key("f1"), key("f4"), key("f10"), key("f11"), key("f12"), key("f13"), key("f24")), (59, 62, 68, 87, 88, 183, 194));
        assert_eq!((key("c"), key("7"), key("0"), key("P"), key("l")), (46, 8, 11, 25, 38));
        assert!(key_on(None, "f25").is_err());
        assert!(key_on(None, "unknown").is_err());
    }

    #[test]
    fn letters_are_where_the_layout_has_them() {
        let (tr, ru) = (keymap::tests::layout("tr"), keymap::tests::layout("ru"));
        let on = |l: &[u8], name| key_on(Some(l), name).ok();
        assert_eq!((on(&tr, "i"), on(&tr, "ş"), on(&tr, "ctrl"), on(&tr, "я")), (Some(40), Some(39), Some(29), None));
        assert_eq!((on(&ru, "c"), on(&ru, "я")), (Some(46), Some(44)));
    }
}
